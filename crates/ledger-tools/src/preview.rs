//! Bounded artifact previews. Only a small window of each file crosses the
//! process boundary; bulk data stays on disk (ADR-006).

use std::fs;
use std::io::Read;
use std::path::Path;

use ledger_core::{ArtifactPreview, PreviewKind};
use serde_json::Value;

use crate::error::ToolError;
use crate::tools::workspace::resolve_existing;

const TABLE_BYTES: u64 = 256 * 1024;
const TEXT_BYTES: u64 = 64 * 1024;
const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 64;
const MAX_CELL_CHARS: usize = 200;

/// Reads a bounded preview of `raw`, which must be a file inside `root`.
pub fn read(root: &Path, raw: &str) -> Result<ArtifactPreview, ToolError> {
    let (path, relative) = resolve_existing(root, raw)?;
    let size = fs::metadata(&path)?.len();
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    Ok(match extension.as_deref() {
        Some("csv") => csv_preview(&path, relative, size, b',')?,
        Some("tsv") => csv_preview(&path, relative, size, b'\t')?,
        Some("json") => json_preview(&path, relative, size)?,
        _ => text_preview(&path, relative, size)?,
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
