//! Bounded tabular previews inside the query worker.

use std::fs;
use std::path::Path;

use ledger_file_reader::read_preview;
use ledger_parquet_io::ParquetIoError;
use ledger_types::{ArtifactPreview, PreviewKind, ScalarValue};

use ledger_tabular_protocol::{WorkerError, WorkerPreviewRequest};

const MAX_COLUMNS: usize = 64;
const MAX_CELL_CHARS: usize = 200;

/// Reads at most the requested rows and formats a bounded table response.
pub fn run(request: WorkerPreviewRequest) -> Result<ArtifactPreview, WorkerError> {
    let path = Path::new(&request.path);
    let size = fs::metadata(path)
        .map_err(ParquetIoError::Io)
        .map_err(failure)?
        .len();
    let table = read_preview(path, request.max_rows).map_err(failure)?;
    let (columns, rows, truncated) = (table.columns, table.rows, table.truncated);
    let limited = truncated || columns.len() > MAX_COLUMNS;
    let headers = columns
        .iter()
        .take(MAX_COLUMNS)
        .map(|column| column.name.clone())
        .collect();
    let rows = rows
        .iter()
        .map(|row| row.iter().take(MAX_COLUMNS).map(display_cell).collect())
        .collect();
    Ok(ArtifactPreview {
        path: request.display,
        kind: PreviewKind::Table,
        bytes: size,
        truncated: limited,
        text: None,
        headers,
        rows,
    })
}

fn failure(error: ParquetIoError) -> WorkerError {
    WorkerError {
        code: error.code(),
        message: error.message(),
    }
}

fn display_cell(value: &Option<ScalarValue>) -> String {
    cell(&ledger_types::cell_text(value))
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

    #[test]
    fn csv_previews_are_bounded_by_rows_and_columns() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("wide.csv");
        let headers = (0..65)
            .map(|index| format!("column{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let first = (0..65)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join(",");
        fs::write(&path, format!("{headers}\n{first}\n{first}\n")).expect("csv");

        let preview = run(WorkerPreviewRequest {
            path: path.display().to_string(),
            display: String::from("wide.csv"),
            max_rows: 1,
        })
        .expect("preview");
        assert_eq!(preview.path, "wide.csv");
        assert_eq!(preview.kind, PreviewKind::Table);
        assert_eq!(preview.headers.len(), MAX_COLUMNS);
        assert_eq!(
            preview.rows,
            vec![(0..64).map(|index| index.to_string()).collect::<Vec<_>>()]
        );
        assert!(preview.truncated);
        assert_eq!(preview.bytes, fs::metadata(path).expect("metadata").len());
    }

    #[test]
    fn display_cells_preserve_scalar_formatting() {
        assert_eq!(
            display_cell(&Some(ScalarValue::String(String::from("  a\n b  ")))),
            "a b"
        );
        assert_eq!(
            display_cell(&Some(ScalarValue::Decimal {
                unscaled: -1234,
                scale: 2,
            })),
            "-12.34"
        );
        assert_eq!(display_cell(&Some(ScalarValue::Date(0))), "1970-01-01");
        assert_eq!(
            display_cell(&Some(ScalarValue::TimestampWithTimezone(0))),
            "1970-01-01T00:00:00.000000Z"
        );
        assert_eq!(display_cell(&None), "");
        let long = display_cell(&Some(ScalarValue::String("x".repeat(201))));
        assert_eq!(long.chars().count(), 201);
        assert!(long.ends_with('…'));
    }
}
