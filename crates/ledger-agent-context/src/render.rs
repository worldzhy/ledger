use std::collections::{BTreeMap, BTreeSet, HashSet};

use ledger_types::{ContextFileDetail, SamplePolicy};

use super::document::render_document;
use super::redact::{infer_kind, is_sensitive, normalized};
use super::scan::{ColumnHint, FileInfo, TableProfile, MAX_COLUMNS, MAX_PROFILE_ROWS};

/// ADR-008 caps L3 at five rows per file.
pub(super) const MAX_SAMPLE_ROWS: u32 = 5;
/// Distinct values tracked per column for the L2 cardinality statistic.
pub(super) const MAX_DISTINCT_TRACK: usize = 2_000;
/// Directories expanded in the summary of files that no longer fit.
const MAX_SUMMARY_DIRS: usize = 5;
/// Shared column names listed once instead of per file.
const MAX_SHARED_COLUMNS: usize = 8;

/// One file's candidate metadata line and optional sample block, decided
/// before the budget is applied.
pub(super) struct PreparedFile {
    pub(super) kind: String,
    pub(super) size: u64,
    pub(super) headers: Vec<String>,
    pub(super) line: String,
    pub(super) columns: String,
    pub(super) compact: String,
    pub(super) detail: ContextFileDetail,
    pub(super) sample: Option<SampleBlock>,
}

pub(super) struct SampleBlock {
    pub(super) text: String,
    pub(super) rows: u64,
    pub(super) columns: Vec<String>,
}

pub(super) fn render_file(file: &FileInfo) -> String {
    let mut line = render_compact(file);
    if let Some(profile) = &file.profile {
        let row_text = if profile.capped {
            format!("≥{MAX_PROFILE_ROWS}")
        } else {
            profile.rows.to_string()
        };
        line.push_str(&format!(" | 行数 {row_text}"));
        if !profile.headers.is_empty() {
            line.push_str(" | 列：");
            for (index, header) in profile.headers.iter().take(MAX_COLUMNS).enumerate() {
                if index > 0 {
                    line.push('，');
                }
                let null_rate = if profile.rows == 0 {
                    0.0
                } else {
                    profile.nulls[index] as f64 / profile.rows as f64 * 100.0
                };
                let distinct = if profile.distinct_capped[index] {
                    format!("≥{}", profile.distinct[index])
                } else {
                    profile.distinct[index].to_string()
                };
                let mut cell = format!(
                    "{header} ({}, 空 {null_rate:.1}%, 唯一 {distinct}",
                    infer_kind(&profile.column_samples[index])
                );
                let non_null = profile.rows.saturating_sub(profile.nulls[index]);
                if profile.hint[index] != ColumnHint::Other && non_null > 0 {
                    let rate = profile.valid[index] as f64 / non_null as f64 * 100.0;
                    cell.push_str(&format!(
                        ", {} 格式 {rate:.1}%",
                        profile.hint[index].label()
                    ));
                }
                cell.push(')');
                line.push_str(&cell);
            }
            if profile.headers.len() > MAX_COLUMNS {
                line.push_str("，…");
            }
        }
    } else if let Some(document) = &file.document {
        line.push_str(" | ");
        line.push_str(&render_document(document));
    } else if let Some(note) = file.note {
        line.push_str(" | ");
        line.push_str(note);
    }
    line
}

/// Renders a schema-only line used when full statistics do not fit.
pub(super) fn render_columns_line(file: &FileInfo) -> String {
    if let Some(profile) = &file.profile {
        if profile.headers.is_empty() {
            return String::new();
        }
        let mut line = format!(
            "- {} | {} | {} B | 列：",
            file.relative, file.kind, file.size
        );
        for (index, header) in profile.headers.iter().take(MAX_COLUMNS).enumerate() {
            if index > 0 {
                line.push('，');
            }
            line.push_str(header);
        }
        if profile.headers.len() > MAX_COLUMNS {
            line.push_str("，…");
        }
        line.push('\n');
        return line;
    }
    if let Some(document) = &file.document {
        return format!(
            "- {} | {} | {} B | {}\n",
            file.relative,
            file.kind,
            file.size,
            render_document(document)
        );
    }
    String::new()
}

/// One-line fallback used when a profiled line no longer fits the budget.
pub(super) fn render_compact(file: &FileInfo) -> String {
    format!("{} | {} | {} B", file.relative, file.kind, file.size)
}

pub(super) struct UnlistedSummary {
    pub(super) full: String,
    pub(super) short: String,
}

#[derive(Default)]
struct DirectoryStats {
    files: usize,
    bytes: u64,
    extensions: BTreeMap<String, usize>,
}

/// Groups files that no longer fit the budget by directory, so the model keeps
/// an overview instead of a bare count of omitted files.
pub(super) fn summarize_unlisted(files: &[PreparedFile]) -> UnlistedSummary {
    let mut groups: BTreeMap<String, DirectoryStats> = BTreeMap::new();
    for file in files {
        let path = file.detail.path.as_str();
        let directory = path
            .rsplit_once('/')
            .map(|(directory, _)| directory)
            .filter(|directory| !directory.is_empty())
            .unwrap_or("根目录");
        let stats = groups.entry(directory.to_string()).or_default();
        stats.files += 1;
        stats.bytes += file.size;
        *stats.extensions.entry(file.kind.clone()).or_default() += 1;
    }
    let mut entries: Vec<(String, DirectoryStats)> = groups.into_iter().collect();
    entries.sort_by(|left, right| {
        right
            .1
            .files
            .cmp(&left.1.files)
            .then_with(|| left.0.cmp(&right.0))
    });
    let total = files.len();
    let expanded: Vec<String> = entries
        .iter()
        .take(MAX_SUMMARY_DIRS)
        .map(|(directory, stats)| {
            let mut kinds: Vec<(&String, &usize)> = stats.extensions.iter().collect();
            kinds.sort_by(|left, right| right.1.cmp(left.1).then_with(|| left.0.cmp(right.0)));
            let kinds = kinds
                .iter()
                .take(4)
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect::<Vec<_>>()
                .join("，");
            format!(
                "{directory} {} 个（{kinds}，{}）",
                stats.files,
                format_size(stats.bytes)
            )
        })
        .collect();
    let remaining_dirs = entries.len().saturating_sub(MAX_SUMMARY_DIRS);
    let full = if remaining_dirs > 0 {
        format!(
            "\n（未展开：{}；等 {remaining_dirs} 个目录）\n",
            expanded.join("；")
        )
    } else {
        format!("\n（未展开：{}）\n", expanded.join("；"))
    };
    let short: Vec<String> = entries
        .iter()
        .take(MAX_SUMMARY_DIRS)
        .map(|(directory, stats)| format!("{directory} {}", stats.files))
        .collect();
    let short_line = if remaining_dirs > 0 {
        format!(
            "\n（未展开 {total} 个文件：{}；等 {remaining_dirs} 个目录）\n",
            short.join("，")
        )
    } else {
        format!("\n（未展开 {total} 个文件：{}）\n", short.join("，"))
    };
    UnlistedSummary {
        full,
        short: short_line,
    }
}

/// Columns that appear in more than one table, shown once instead of per file.
pub(super) fn shared_columns(files: &[Vec<String>]) -> Option<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for headers in files {
        let unique: BTreeSet<&String> = headers.iter().collect();
        for header in unique {
            if !header.trim().is_empty() {
                *counts.entry(header.clone()).or_default() += 1;
            }
        }
    }
    let mut shared: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .collect();
    if shared.is_empty() {
        return None;
    }
    shared.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let text = shared
        .iter()
        .take(MAX_SHARED_COLUMNS)
        .map(|(name, count)| format!("{name}（{count} 个文件）"))
        .collect::<Vec<_>>()
        .join("，");
    Some(format!("\n共享字段：{text}\n"))
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Decides whether this turn may carry L3 samples. Samples need both an
/// endpoint granted by the project and a non-empty column whitelist.
pub(super) fn sample_decision(
    policy: &SamplePolicy,
    endpoint_allowed: bool,
) -> (bool, Option<String>) {
    if policy.allowed_endpoints.is_empty() {
        return (false, None);
    }
    if !endpoint_allowed {
        return (
            false,
            Some(String::from("当前模型端点未在样本授权列表中，未发送样本")),
        );
    }
    if policy.columns.iter().all(|column| column.trim().is_empty()) {
        return (
            false,
            Some(String::from("项目策略未列出样本白名单列，未发送任何样本")),
        );
    }
    (true, None)
}

pub(super) fn selected_columns(profile: &TableProfile, allowed: &HashSet<String>) -> Vec<usize> {
    profile
        .headers
        .iter()
        .enumerate()
        .take(MAX_COLUMNS)
        .filter(|(index, header)| {
            allowed.contains(&normalized(header))
                && !is_sensitive(header)
                && !profile.sensitive[*index]
        })
        .map(|(index, _)| index)
        .collect()
}

pub(super) fn render_sample(
    path: &str,
    profile: &TableProfile,
    columns: &[usize],
    rows: usize,
) -> Option<String> {
    let names: Vec<&str> = columns
        .iter()
        .map(|index| profile.headers[*index].as_str())
        .collect();
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(Vec::new());
    writer.write_record(&names).ok()?;
    for row in profile.row_samples.iter().take(rows) {
        let values: Vec<&str> = columns
            .iter()
            .map(|index| row.get(*index).map(String::as_str).unwrap_or(""))
            .collect();
        writer.write_record(&values).ok()?;
    }
    let body = String::from_utf8_lossy(&writer.into_inner().unwrap_or_default()).into_owned();
    let mut block = format!(
        "### {path}（{rows} 行；列：{}）\n```csv\n",
        names.join("，")
    );
    block.push_str(&body);
    if !body.ends_with('\n') {
        block.push('\n');
    }
    block.push_str("```\n\n");
    Some(block)
}
