//! Bounded artifact previews. Only a small window of each file crosses the
//! process boundary; bulk data stays on disk (ADR-006).

use std::fs;
use std::io::Read;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use ledger_core::{ArtifactPreview, PreviewKind};
use serde_json::Value;

use crate::error::ToolError;
use crate::tools::db::cell as scalar_cell;
use crate::tools::workspace::{resolve_existing, resolve_existing_internal};

const TABLE_BYTES: u64 = 256 * 1024;
const TEXT_BYTES: u64 = 64 * 1024;
const MAX_EXCEL_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 64;
const MAX_CELL_CHARS: usize = 200;

/// Reads a bounded preview of `raw`, which must be a file inside `root`.
pub fn read(root: &Path, raw: &str) -> Result<ArtifactPreview, ToolError> {
    read_with(root, raw, false)
}

/// Host-only variant: internal artifacts under `.ledger` are readable.
pub fn read_internal(root: &Path, raw: &str) -> Result<ArtifactPreview, ToolError> {
    read_with(root, raw, true)
}

fn read_with(root: &Path, raw: &str, allow_ledger: bool) -> Result<ArtifactPreview, ToolError> {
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
        Some("csv") => csv_preview(&path, relative, size, b',')?,
        Some("tsv") => csv_preview(&path, relative, size, b'\t')?,
        Some("xlsx") | Some("xls") => excel_preview(&path, relative, size)?,
        Some("json") => json_preview(&path, relative, size)?,
        Some("parquet") => read_parquet(&path, relative, MAX_ROWS)?,
        _ => text_preview(&path, relative, size)?,
    })
}

/// Reads a bounded preview of one Parquet file by absolute path.
///
/// Callers resolve and verify the file first: batches and diff results live
/// under `.ledger`, so [`read`] and its workspace rules do not apply.
pub fn read_parquet(
    path: &Path,
    display: String,
    max_rows: usize,
) -> Result<ArtifactPreview, ToolError> {
    let size = fs::metadata(path)?.len();
    let (columns, rows, truncated) = ledger_batch::read_table_limit(path, max_rows)?;
    let limited = truncated || columns.len() > MAX_COLUMNS;
    let headers = columns
        .iter()
        .take(MAX_COLUMNS)
        .map(|column| column.name.clone())
        .collect();
    let rows = rows
        .iter()
        .map(|row| row.iter().take(MAX_COLUMNS).map(scalar_cell).collect())
        .collect();
    Ok(ArtifactPreview {
        path: display,
        kind: PreviewKind::Table,
        bytes: size,
        truncated: limited,
        text: None,
        headers,
        rows,
    })
}

fn csv_preview(
    path: &Path,
    relative: String,
    size: u64,
    delimiter: u8,
) -> Result<ArtifactPreview, ToolError> {
    let (data, truncated) = read_window(path, TABLE_BYTES)?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(data.as_slice());
    let headers = match reader.headers() {
        Ok(headers) => headers.iter().take(MAX_COLUMNS).map(cell).collect(),
        Err(_) => Vec::new(),
    };

    let mut rows = Vec::new();
    let mut truncated = truncated;
    for record in reader.records() {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        match record {
            Ok(record) => rows.push(record.iter().take(MAX_COLUMNS).map(cell).collect()),
            Err(_) => {
                truncated = true;
                break;
            }
        }
    }

    Ok(ArtifactPreview {
        path: relative,
        kind: PreviewKind::Table,
        bytes: size,
        truncated,
        text: None,
        headers,
        rows,
    })
}

fn excel_preview(path: &Path, relative: String, size: u64) -> Result<ArtifactPreview, ToolError> {
    if size > MAX_EXCEL_BYTES {
        return Err(ToolError::InvalidRequest(format!(
            "Excel 文件超过 {} MiB，暂不支持预览",
            MAX_EXCEL_BYTES / (1024 * 1024)
        )));
    }
    let mut workbook = open_workbook_auto(path)
        .map_err(|error| ToolError::InvalidRequest(format!("无法读取 Excel：{error}")))?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| ToolError::InvalidRequest(String::from("Excel 没有可读工作表")))?
        .map_err(|error| ToolError::InvalidRequest(format!("无法读取 Excel 工作表：{error}")))?;

    let mut sheet_rows = range.rows();
    let mut headers = match sheet_rows.next() {
        Some(row) => row.iter().take(MAX_COLUMNS).map(excel_cell).collect(),
        None => Vec::new(),
    };
    while headers
        .last()
        .is_some_and(|header| header.trim().is_empty())
    {
        headers.pop();
    }
    let width = headers.len();

    let mut rows = Vec::new();
    let mut truncated = false;
    for row in sheet_rows {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        let mut cells: Vec<String> = row.iter().take(MAX_COLUMNS).map(excel_cell).collect();
        while cells.last().is_some_and(|cell| cell.trim().is_empty()) {
            cells.pop();
        }
        if cells.len() > width {
            cells.truncate(width);
        }
        cells.resize(width, String::new());
        rows.push(cells);
    }

    Ok(ArtifactPreview {
        path: relative,
        kind: PreviewKind::Table,
        bytes: size,
        truncated,
        text: None,
        headers,
        rows,
    })
}

fn excel_cell(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn json_preview(path: &Path, relative: String, size: u64) -> Result<ArtifactPreview, ToolError> {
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
fn table_from_json(path: &Path) -> Result<Option<Table>, ToolError> {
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

fn text_preview(path: &Path, relative: String, size: u64) -> Result<ArtifactPreview, ToolError> {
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

fn read_window(path: &Path, limit: u64) -> Result<(Vec<u8>, bool), ToolError> {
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

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn csv_becomes_a_bounded_table() {
        let root = workspace();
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
        let root = workspace();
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
        let root = workspace();
        let contents = r#"[{"a":1,"b":"x"},{"a":2,"c":true}]"#;
        fs::write(root.path().join("rows.json"), contents).expect("write");

        let preview = read(root.path(), "rows.json").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers, vec!["a", "b", "c"]);
        assert_eq!(preview.rows[1], vec!["2", "", "true"]);
    }

    #[test]
    fn non_tabular_json_falls_back_to_text() {
        let root = workspace();
        fs::write(root.path().join("notes.json"), r#"{"a":1}"#).expect("write");

        let preview = read(root.path(), "notes.json").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Text);
        assert_eq!(preview.text.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn internal_artifacts_preview_only_through_internal_reads() {
        let directory = workspace();
        let relative = ".ledger/diffs/demo/result.parquet";
        let path = directory.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        let columns = vec![ledger_core::ColumnSchema {
            name: String::from("id"),
            logical_type: ledger_core::LogicalType::Int64,
            nullable: false,
        }];
        let rows = vec![vec![Some(ledger_core::ScalarValue::Int64(1))]];
        let batch = ledger_batch::record_batch(&columns, &rows).expect("batch");
        let mut sink = ledger_batch::BatchSink::create(&path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");

        assert!(read(directory.path(), relative).is_err());
        let preview = read_internal(directory.path(), relative).expect("internal");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.rows, vec![vec![String::from("1")]]);
    }

    #[test]
    fn parquet_files_preview_as_bounded_tables() {
        let directory = workspace();
        let path = directory.path().join("result.parquet");
        let columns = vec![
            ledger_core::ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_core::LogicalType::Int64,
                nullable: false,
            },
            ledger_core::ColumnSchema {
                name: String::from("name"),
                logical_type: ledger_core::LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![
                Some(ledger_core::ScalarValue::Int64(1)),
                Some(ledger_core::ScalarValue::String(String::from("a"))),
            ],
            vec![Some(ledger_core::ScalarValue::Int64(2)), None],
        ];
        let batch = ledger_batch::record_batch(&columns, &rows).expect("batch");
        let mut sink = ledger_batch::BatchSink::create(&path, &columns).expect("sink");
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
        let root = workspace();
        fs::write(root.path().join("blob.bin"), [0xff, 0xfe, 0x00]).expect("write");

        let preview = read(root.path(), "blob.bin").expect("preview");
        assert_eq!(preview.kind, PreviewKind::Binary);
        assert!(preview.text.is_none());
        assert!(read(root.path(), "../secret.csv").is_err());
        assert!(read(root.path(), ".ledger/runs").is_err());
    }
}
