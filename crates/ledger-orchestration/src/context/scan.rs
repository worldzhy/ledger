use std::path::Path;

use ledger_types::{cell_text, DocumentSummary};
use walkdir::DirEntry;

use crate::store;
use crate::workbench::profile::{profile, ProfileOptions, TableProfile as TableStats};

use super::document::{profile_docx, profile_pdf, MAX_DOCUMENT_PROFILE_BYTES};
use super::redact::{content_sensitive, infer_hint};
use super::render::{MAX_DISTINCT_TRACK, MAX_SAMPLE_ROWS};

pub(super) const MAX_FILES: usize = 200;
pub(super) const MAX_PROFILE_ROWS: u64 = 10_000;
pub(super) const MAX_COLUMNS: usize = 40;
/// Excel workbooks are parsed in-process, so only profile modest files.
const MAX_EXCEL_PROFILE_BYTES: u64 = 64 * 1024 * 1024;
/// JSON documents are parsed into memory as well.
pub(super) const MAX_JSON_PROFILE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) struct FileInfo {
    pub(super) relative: String,
    pub(super) kind: String,
    pub(super) size: u64,
    pub(super) profile: Option<TableProfile>,
    pub(super) document: Option<DocumentSummary>,
    pub(super) note: Option<&'static str>,
}

/// Columnar view shared by CSV, Excel, JSON and JSON Lines files.
pub(super) struct TableProfile {
    pub(super) headers: Vec<String>,
    pub(super) rows: u64,
    pub(super) capped: bool,
    pub(super) nulls: Vec<u64>,
    /// Up to five non-empty values per column, used only to infer a kind.
    pub(super) column_samples: Vec<Vec<String>>,
    /// The first rows of the file, used only for L3 when allowed.
    pub(super) row_samples: Vec<Vec<String>>,
    /// Columns whose sampled values matched a sensitive pattern.
    pub(super) sensitive: Vec<bool>,
    /// Approximate distinct non-empty values per column.
    pub(super) distinct: Vec<u64>,
    /// Whether the distinct count stopped tracking (reported as `≥`).
    pub(super) distinct_capped: Vec<bool>,
    /// Value family inferred from samples, used for the validity rate.
    pub(super) hint: Vec<ColumnHint>,
    /// Values matching the inferred family.
    pub(super) valid: Vec<u64>,
}

/// Value family used to report a format-validity rate in L2.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ColumnHint {
    Other,
    Email,
    Phone,
    Date,
}

impl ColumnHint {
    pub(super) fn label(self) -> &'static str {
        match self {
            ColumnHint::Other => "other",
            ColumnHint::Email => "email",
            ColumnHint::Phone => "phone",
            ColumnHint::Date => "date",
        }
    }
}

pub(super) fn inspect(workspace: &Path, entry: &DirEntry) -> FileInfo {
    let path = entry.path();
    let relative = store::relative_path(workspace, path);
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let kind = if extension.is_empty() {
        String::from("file")
    } else {
        extension.clone()
    };
    let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut info = FileInfo {
        relative,
        kind,
        size,
        profile: None,
        document: None,
        note: None,
    };
    let excel = extension == "xlsx" || extension == "xls";
    if extension == "csv" || excel {
        if excel && size > MAX_EXCEL_PROFILE_BYTES {
            info.note = Some("Excel 文件较大，未解析列信息");
        } else {
            match profile_file(path) {
                Ok(profile) => info.profile = Some(profile),
                Err(note) => info.note = Some(note),
            }
        }
    } else if extension == "json" || extension == "jsonl" || extension == "ndjson" {
        if extension == "json" && size > MAX_JSON_PROFILE_BYTES {
            info.note = Some("JSON 文件较大，未解析结构");
        } else {
            match profile_file(path) {
                Ok(profile) => info.profile = Some(profile),
                Err(note) => info.note = Some(note),
            }
        }
    } else if extension == "pdf" || extension == "docx" {
        if size > MAX_DOCUMENT_PROFILE_BYTES {
            info.note = Some("文档较大，未解析结构");
        } else {
            let profile = if extension == "pdf" {
                profile_pdf(path)
            } else {
                profile_docx(path)
            };
            match profile {
                Ok(document) => info.document = Some(document),
                Err(note) => info.note = Some(note),
            }
        }
    }
    info
}

/// Profiles one table file through the shared reader.
///
/// Only headers, statistics and a few sample values are kept, so a large file
/// never materializes in the context bundle.
fn profile_file(path: &Path) -> Result<TableProfile, &'static str> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let unreadable = match extension.as_str() {
        "xlsx" | "xls" => "Excel 无法读取",
        "json" | "jsonl" | "ndjson" => "JSON 无法读取",
        _ => "CSV 无法读取",
    };
    let table =
        ledger_file_reader::read(path, &ledger_file_reader::ReadOptions::preview(cap_rows()))
            .map_err(|_| unreadable)?;
    let stats = profile(
        &table.columns,
        &table.rows,
        ProfileOptions {
            max_distinct: MAX_DISTINCT_TRACK,
        },
    );
    Ok(assemble_profile(table, stats))
}

fn cap_rows() -> usize {
    usize::try_from(MAX_PROFILE_ROWS).unwrap_or(usize::MAX)
}

/// Combines reader statistics with the samples used for hints and redaction.
fn assemble_profile(table: ledger_file_reader::TableData, stats: TableStats) -> TableProfile {
    let headers: Vec<String> = table
        .columns
        .into_iter()
        .map(|column| column.name)
        .collect();
    let width = headers.len().min(MAX_COLUMNS);
    let mut column_samples = vec![Vec::new(); width];
    let mut row_samples: Vec<Vec<String>> = Vec::new();

    for row in &table.rows {
        let values: Vec<String> = (0..width)
            .map(|index| {
                row.get(index)
                    .map(cell_text)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .collect();
        for (index, value) in values.iter().enumerate() {
            if !value.is_empty() && column_samples[index].len() < MAX_SAMPLE_ROWS as usize {
                column_samples[index].push(value.clone());
            }
        }
        if row_samples.len() < MAX_SAMPLE_ROWS as usize {
            row_samples.push(values);
        }
    }

    let nulls: Vec<u64> = stats
        .columns
        .iter()
        .take(width)
        .map(|column| column.nulls)
        .collect();
    let distinct: Vec<u64> = stats
        .columns
        .iter()
        .take(width)
        .map(|column| column.distinct)
        .collect();
    let distinct_capped: Vec<bool> = stats
        .columns
        .iter()
        .take(width)
        .map(|column| column.distinct_capped)
        .collect();

    let sensitive: Vec<bool> = column_samples
        .iter()
        .map(|samples| content_sensitive(samples))
        .collect();
    let hint: Vec<ColumnHint> = column_samples
        .iter()
        .map(|samples| infer_hint(samples))
        .collect();
    let valid: Vec<u64> = hint
        .iter()
        .enumerate()
        .map(|(index, hint)| {
            let column = &stats.columns[index];
            match hint {
                ColumnHint::Email => column.email_hits,
                ColumnHint::Phone => column.phone_hits,
                ColumnHint::Date => column.date_hits,
                ColumnHint::Other => 0,
            }
        })
        .collect();

    TableProfile {
        headers,
        rows: stats.rows,
        capped: table.truncated,
        nulls,
        column_samples,
        row_samples,
        sensitive,
        distinct,
        distinct_capped,
        hint,
        valid,
    }
}

pub(super) fn is_excluded(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    matches!(name.as_ref(), ".ledger" | ".git" | "node_modules" | ".venv")
}
