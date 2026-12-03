//! Bounded artifact previews. Only a small window of each file crosses the
//! process boundary; bulk data stays on disk (ADR-006).

use std::fs;
use std::io::Read;
use std::path::Path;

use ledger_tabular_protocol::WorkerPreviewRequest;
use ledger_types::{ArtifactPreview, PreviewKind};
use serde_json::Value;

use crate::error::WorkspaceError;
use crate::paths::{resolve_existing, resolve_existing_internal};

const TABLE_BYTES: u64 = 256 * 1024;
const TEXT_BYTES: u64 = 64 * 1024;
const MAX_EXCEL_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 64;
const MAX_CELL_CHARS: usize = 200;

/// Reads a bounded preview of `raw`, which must be a file inside `root`.
pub fn read(root: &Path, raw: &str) -> Result<ArtifactPreview, WorkspaceError> {
    read_with(root, raw, false)
}

/// Host-only variant: internal artifacts under `.ledger` are readable.
pub fn read_internal(root: &Path, raw: &str) -> Result<ArtifactPreview, WorkspaceError> {
    read_with(root, raw, true)
}

fn read_with(
    root: &Path,
    raw: &str,
    allow_ledger: bool,
) -> Result<ArtifactPreview, WorkspaceError> {
    let (path, relative) = if allow_ledger {
        resolve_existing_internal(root, raw)?
    } else {
        resolve_existing(root, raw)?
    };
    let size = fs::metadata(&path)?.len();
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    Ok(match extension.as_deref() {
        Some("csv") | Some("tsv") | Some("xlsx") | Some("xls") | Some("parquet") => {
            if matches!(extension.as_deref(), Some("xlsx") | Some("xls")) && size > MAX_EXCEL_BYTES
            {
                return Err(WorkspaceError::InvalidRequest(format!(
                    "Excel 文件超过 {} MiB，暂不支持预览",
                    MAX_EXCEL_BYTES / (1024 * 1024)
                )));
            }
            table_preview(&path, relative, MAX_ROWS)?
        }
        Some("json") => json_preview(&path, relative, size)?,
        _ => text_preview(&path, relative, size)?,
    })
}

/// Reads a bounded preview through the query worker.
///
/// The worker uses `ledger-parquet-io`, so previews agree with diffs and extraction
/// on headers, blank handling and truncation without parsing tables here.
fn table_preview(
    path: &Path,
    display: String,
    max_rows: usize,
) -> Result<ArtifactPreview, WorkspaceError> {
    let request = WorkerPreviewRequest {
        path: path.display().to_string(),
        display,
        max_rows,
    };
    ledger_tabular_client::preview(&request).map_err(|error| WorkspaceError::Coded {
        code: error.code,
        message: error.message,
    })
}

/// Reads a bounded preview of one Parquet file by absolute path.
///
/// Callers resolve and verify the file first: batches and diff results live
/// under `.ledger`, so [`read`] and its project_dir rules do not apply.
pub fn read_parquet(
    path: &Path,
    display: String,
    max_rows: usize,
) -> Result<ArtifactPreview, WorkspaceError> {
    table_preview(path, display, max_rows)
}

fn json_preview(
    path: &Path,
    relative: String,
    size: u64,
) -> Result<ArtifactPreview, WorkspaceError> {
    Ok(match table_from_json(path)? {
        Some((headers, rows, truncated)) => ArtifactPreview {
            path: relative,
            kind: PreviewKind::Table,
            bytes: size,
            truncated,
            text: None,
            headers,
            rows,
        },
        None => text_preview(path, relative, size)?,
    })
}

/// Column names, rows and whether the source was truncated.
type Table = (Vec<String>, Vec<Vec<String>>, bool);

/// Arrays of objects become tables; anything else is shown as text.
fn table_from_json(path: &Path) -> Result<Option<Table>, WorkspaceError> {
    let (data, mut truncated) = read_window(path, TABLE_BYTES)?;
    let value: Value = match serde_json::from_slice(&data) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let items = match value.as_array() {
        Some(items) if !items.is_empty() => items,
        _ => return Ok(None),
    };
    if items.iter().any(|item| !item.is_object()) {
        return Ok(None);
    }

    let mut headers: Vec<String> = Vec::new();
    for item in items.iter().take(MAX_ROWS) {
        let object = item.as_object().expect("checked above");
        for key in object.keys() {
            if headers.len() >= MAX_COLUMNS {
                truncated = true;
                break;
            }
            if !headers.iter().any(|existing| existing == key) {
                headers.push(key.clone());
            }
        }
    }

    if items.len() > MAX_ROWS {
        truncated = true;
    }
    let rows = items
        .iter()
        .take(MAX_ROWS)
        .map(|item| {
            headers
                .iter()
                .map(|header| match item.get(header) {
                    Some(value) => json_cell(value),
                    None => String::new(),
                })
                .collect()
        })
        .collect();

    Ok(Some((headers, rows, truncated)))
}

fn json_cell(value: &Value) -> String {
    match value {
        Value::String(text) => cell(text),
        Value::Null => String::new(),
        other => cell(&other.to_string()),
    }
}

fn text_preview(
    path: &Path,
    relative: String,
    size: u64,
) -> Result<ArtifactPreview, WorkspaceError> {
    let (data, truncated) = read_window(path, TEXT_BYTES)?;
    Ok(match decode(&data) {
        Some(text) => ArtifactPreview {
            path: relative,
            kind: PreviewKind::Text,
            bytes: size,
            truncated,
            text: Some(text),
            headers: Vec::new(),
            rows: Vec::new(),
        },
        None => ArtifactPreview {
            path: relative,
            kind: PreviewKind::Binary,
            bytes: size,
            truncated: false,
            text: None,
            headers: Vec::new(),
            rows: Vec::new(),
        },
    })
}

/// A window that ends mid-character is still text; the partial tail is dropped.
fn decode(data: &[u8]) -> Option<String> {
    match std::str::from_utf8(data) {
        Ok(text) => Some(text.to_string()),
        Err(error) if error.error_len().is_none() => {
            Some(String::from_utf8_lossy(&data[..error.valid_up_to()]).to_string())
        }
        Err(_) => None,
    }
}

fn read_window(path: &Path, limit: u64) -> Result<(Vec<u8>, bool), WorkspaceError> {
    let size = fs::metadata(path)?.len();
    let mut buffer = Vec::new();
    fs::File::open(path)?.take(limit).read_to_end(&mut buffer)?;
    Ok((buffer, size > limit))
}

fn cell(raw: &str) -> String {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text: String = single.chars().take(MAX_CELL_CHARS).collect();
    if single.chars().count() > MAX_CELL_CHARS {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    fn prepare_worker() {
        if std::env::var_os("LEDGER_TABULAR_ENGINE_BIN").is_some() {
            return;
        }
        let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
        let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(name);
        assert!(
            candidate.is_file(),
            "build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN before running preview tests"
        );
        std::env::set_var("LEDGER_TABULAR_ENGINE_BIN", candidate);
    }

    #[test]
    fn csv_becomes_a_bounded_table() {
        prepare_worker();
        let root = project_dir();
        let contents = "month,amount\n2026-01,10\n2026-02,20\n";
        fs::write(root.path().join("out.csv"), contents).expect("write");

        let preview = read(root.path(), "out.csv").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers, vec!["month", "amount"]);
        assert_eq!(
            preview.rows,
            vec![vec!["2026-01", "10"], vec!["2026-02", "20"]]
        );
        assert!(!preview.truncated);
    }

    #[test]
    fn xlsx_becomes_a_bounded_table() {
        prepare_worker();
        let root = project_dir();
        let mut book = rust_xlsxwriter::Workbook::new();
        let sheet = book.add_worksheet();
        sheet.write_string(0, 0, "month").expect("header");
        sheet.write_string(0, 1, "amount").expect("header");
        sheet.write_string(1, 0, "2026-01").expect("cell");
        sheet.write_string(1, 1, "10").expect("cell");
        book.save(root.path().join("sales.xlsx")).expect("xlsx");

        let preview = read(root.path(), "sales.xlsx").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers, vec!["month", "amount"]);
        assert_eq!(preview.rows, vec![vec!["2026-01", "10"]]);
        assert!(!preview.truncated);
    }

    #[test]
    fn json_arrays_of_objects_become_tables() {
        let root = project_dir();
        let contents = r#"[{"a":1,"b":"x"},{"a":2,"c":true}]"#;
        fs::write(root.path().join("rows.json"), contents).expect("write");

        let preview = read(root.path(), "rows.json").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers, vec!["a", "b", "c"]);
        assert_eq!(preview.rows[1], vec!["2", "", "true"]);
    }

    #[test]
    fn non_tabular_json_falls_back_to_text() {
        let root = project_dir();
        fs::write(root.path().join("notes.json"), r#"{"a":1}"#).expect("write");

        let preview = read(root.path(), "notes.json").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Text);
        assert_eq!(preview.text.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn internal_artifacts_preview_only_through_internal_reads() {
        prepare_worker();
        let directory = project_dir();
        let relative = ".ledger/diffs/demo/result.parquet";
        let path = directory.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        let columns = vec![ledger_types::ColumnSchema {
            name: String::from("id"),
            logical_type: ledger_types::LogicalType::Int64,
            nullable: false,
        }];
        let rows = vec![vec![Some(ledger_types::ScalarValue::Int64(1))]];
        let batch = ledger_parquet_io::record_batch(&columns, &rows).expect("batch");
        let mut sink = ledger_parquet_io::BatchSink::create(&path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");

        assert!(read(directory.path(), relative).is_err());
        let preview = read_internal(directory.path(), relative).expect("internal");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.rows, vec![vec![String::from("1")]]);
    }

    #[test]
    fn parquet_files_preview_as_bounded_tables() {
        prepare_worker();
        let directory = project_dir();
        let path = directory.path().join("result.parquet");
        let columns = vec![
            ledger_types::ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_types::LogicalType::Int64,
                nullable: false,
            },
            ledger_types::ColumnSchema {
                name: String::from("name"),
                logical_type: ledger_types::LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![
                Some(ledger_types::ScalarValue::Int64(1)),
                Some(ledger_types::ScalarValue::String(String::from("a"))),
            ],
            vec![Some(ledger_types::ScalarValue::Int64(2)), None],
        ];
        let batch = ledger_parquet_io::record_batch(&columns, &rows).expect("batch");
        let mut sink = ledger_parquet_io::BatchSink::create(&path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");

        let preview =
            read_parquet(&path, String::from("diffs/id/result.parquet"), 1).expect("preview");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers, vec!["id", "name"]);
        assert_eq!(preview.rows, vec![vec!["1", "a"]]);
        assert!(preview.truncated);
        assert_eq!(preview.path, "diffs/id/result.parquet");
        assert_eq!(preview.bytes, fs::metadata(&path).expect("size").len());

        let all = read_parquet(&path, String::from("result.parquet"), MAX_ROWS).expect("all");
        assert!(!all.truncated);
        assert_eq!(all.rows[1], vec!["2", ""]);

        let routed = read(directory.path(), "result.parquet").expect("routed");
        assert_eq!(routed.kind, PreviewKind::Table);
        assert_eq!(routed.headers, vec!["id", "name"]);
    }

    #[test]
    fn binary_and_paths_outside_the_workspace_are_rejected() {
        let root = project_dir();
        fs::write(root.path().join("blob.bin"), [0xff, 0xfe, 0x00]).expect("write");

        let preview = read(root.path(), "blob.bin").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Binary);
        assert!(preview.text.is_none());
        assert!(read(root.path(), "../secret.csv").is_err());
        assert!(read(root.path(), ".ledger/runs").is_err());
    }
}
