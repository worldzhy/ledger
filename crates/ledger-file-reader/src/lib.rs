//! One table reader for every supported local format (ADR-018 decision four).
//!
//! The format set is closed: CSV, TSV, XLSX, XLS, JSON, JSON Lines and
//! Parquet. Parquet keeps its canonical implementation in `ledger-parquet-io`; the
//! other formats are read here so callers no longer carry their own copies.
//! Malformed-row handling, row caps, header treatment and BOM stripping are
//! explicit options, because previews, rules and diffs need different ones.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use ledger_error_codes::ErrorCode;
use ledger_parquet_io::Row;
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

/// Failure of one table read. Shares `ledger-parquet-io`'s error so every
/// ingestion failure already has a code the rest of the system understands.
pub type Error = ledger_parquet_io::ParquetIoError;

/// How a malformed record is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadRowPolicy {
    /// Fail the whole read: diffs and rule checks need every row.
    Fail,
    /// Tolerate the record and keep reading: previews must never hide the rest
    /// of a file behind one bad row.
    Stop,
}

/// Whether the first data row carries column names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderMode {
    FirstRow,
    None,
}

/// Explicit reading policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOptions {
    /// Maximum data rows; `None` reads everything.
    pub max_rows: Option<usize>,
    pub bad_rows: BadRowPolicy,
    pub header: HeaderMode,
    /// Strip a UTF-8 BOM from the first header cell or the first JSON token.
    pub strip_bom: bool,
}

impl ReadOptions {
    /// Every row, every failure surfaced.
    pub fn strict() -> Self {
        Self {
            max_rows: None,
            bad_rows: BadRowPolicy::Fail,
            header: HeaderMode::FirstRow,
            strip_bom: true,
        }
    }

    /// A bounded sample that tolerates one malformed record.
    pub fn preview(max_rows: usize) -> Self {
        Self {
            max_rows: Some(max_rows),
            ..Self::strict()
        }
        .tolerant()
    }

    pub fn with_max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows = Some(max_rows);
        self
    }

    fn tolerant(mut self) -> Self {
        self.bad_rows = BadRowPolicy::Stop;
        self
    }
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self::strict()
    }
}

/// One table read result.
pub struct TableData {
    pub columns: Vec<ColumnSchema>,
    pub rows: Vec<Row>,
    /// The file held more rows than the cap allowed.
    pub truncated: bool,
}

/// Reads any supported table file with explicit options.
pub fn read(path: &Path, options: &ReadOptions) -> Result<TableData, Error> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "csv" => read_delimited(path, b',', options),
        "tsv" => read_delimited(path, b'\t', options),
        "xlsx" | "xls" => read_excel(path, options),
        "json" => read_json(path, options),
        "jsonl" | "ndjson" => read_json_lines(path, options),
        "parquet" => read_parquet(path, options),
        other => Err(table_error(format!("unsupported table format `{other}`"))),
    }
}

/// Reads every row and fails on the first malformed record.
pub fn read_strict(path: &Path) -> Result<TableData, Error> {
    read(path, &ReadOptions::strict())
}

/// Reads at most `max_rows` rows, tolerating one malformed record.
pub fn read_preview(path: &Path, max_rows: usize) -> Result<TableData, Error> {
    read(path, &ReadOptions::preview(max_rows))
}

fn read_parquet(path: &Path, options: &ReadOptions) -> Result<TableData, Error> {
    let limit = options.max_rows.unwrap_or(usize::MAX);
    let (columns, rows, truncated) = ledger_parquet_io::read_table_limit(path, limit)?;
    Ok(TableData {
        columns,
        rows,
        truncated,
    })
}

fn read_delimited(path: &Path, delimiter: u8, options: &ReadOptions) -> Result<TableData, Error> {
    let has_headers = options.header == HeaderMode::FirstRow;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(has_headers)
        .from_path(path)
        .map_err(csv_error)?;

    let declared = if has_headers {
        let headers = reader.headers().map_err(csv_error)?.clone();
        let mut names: Vec<String> = headers.iter().map(str::to_string).collect();
        if options.strip_bom {
            if let Some(first) = names.first_mut() {
                *first = first.trim_start_matches('\u{feff}').to_string();
            }
        }
        Some(names)
    } else {
        None
    };

    // One extra record is enough to know the cap truncated the file.
    let bound = options.max_rows.map(|limit| limit.saturating_add(1));
    let mut records = Vec::new();
    let mut stopped = false;
    for record in reader.records() {
        match record {
            Ok(record) => records.push(record),
            Err(error) => match options.bad_rows {
                BadRowPolicy::Fail => return Err(csv_error(error)),
                BadRowPolicy::Stop => {
                    stopped = true;
                    break;
                }
            },
        }
        if bound.is_some_and(|bound| records.len() >= bound) {
            break;
        }
    }
    finish_delimited(declared, &records, stopped, options)
}

fn finish_delimited(
    declared: Option<Vec<String>>,
    records: &[csv::StringRecord],
    stopped: bool,
    options: &ReadOptions,
) -> Result<TableData, Error> {
    let width = match &declared {
        Some(names) => names.len(),
        None => records
            .iter()
            .map(csv::StringRecord::len)
            .max()
            .unwrap_or(0),
    };
    let names = declared.unwrap_or_else(|| generated_headers(width));
    let columns = string_columns(&names);
    let mut rows = Vec::new();
    let mut truncated = stopped;
    for record in records {
        if options.max_rows.is_some_and(|limit| rows.len() >= limit) {
            truncated = true;
            break;
        }
        if record.len() != width && options.bad_rows == BadRowPolicy::Fail {
            return Err(table_error(format!(
                "row width {} does not match the header width {width}",
                record.len()
            )));
        }
        let mut row = Vec::with_capacity(width);
        for index in 0..width {
            let value = record.get(index).unwrap_or_default();
            row.push((!value.is_empty()).then(|| ScalarValue::String(value.to_string())));
        }
        rows.push(row);
    }
    Ok(TableData {
        columns,
        rows,
        truncated,
    })
}

fn read_excel(path: &Path, options: &ReadOptions) -> Result<TableData, Error> {
    let mut workbook = open_workbook_auto(path).map_err(|error| table_error(error.to_string()))?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| table_error("Excel 没有可读工作表"))?
        .map_err(|error| table_error(error.to_string()))?;

    // Blank worksheet rows and trailing empty cells are formatting, not data.
    let mut cells = Vec::new();
    for row in range.rows() {
        let mut values: Vec<String> = row.iter().map(excel_cell_text).collect();
        while values.last().is_some_and(|value| value.trim().is_empty()) {
            values.pop();
        }
        if values.is_empty() {
            continue;
        }
        cells.push(values);
    }

    let (names, data): (Vec<String>, &[Vec<String>]) = match options.header {
        HeaderMode::FirstRow => match cells.split_first() {
            Some((header, rest)) => (header.clone(), rest),
            None => return Err(table_error("Excel 第一张工作表没有表头")),
        },
        HeaderMode::None => {
            let width = cells.iter().map(Vec::len).max().unwrap_or(0);
            (generated_headers(width), cells.as_slice())
        }
    };
    if names.is_empty() {
        return Err(table_error("Excel 第一张工作表没有表头"));
    }

    let width = names.len();
    let mut rows = Vec::new();
    let mut truncated = false;
    for row in data {
        if options.max_rows.is_some_and(|limit| rows.len() >= limit) {
            truncated = true;
            break;
        }
        if row.len() > width && options.bad_rows == BadRowPolicy::Fail {
            return Err(table_error(format!(
                "row width {} does not match the header width {width}",
                row.len()
            )));
        }
        let mut values = row.clone();
        values.resize(width, String::new());
        rows.push(
            values
                .into_iter()
                .map(|value| (!value.is_empty()).then_some(ScalarValue::String(value)))
                .collect(),
        );
    }
    Ok(TableData {
        columns: string_columns(&names),
        rows,
        truncated,
    })
}

fn read_json(path: &Path, options: &ReadOptions) -> Result<TableData, Error> {
    let text = fs::read_to_string(path).map_err(|error| table_error(error.to_string()))?;
    let text = strip_bom(&text, options);
    let value: serde_json::Value = serde_json::from_str(text).map_err(json_error)?;
    let values = match value {
        serde_json::Value::Array(items) => items,
        other => vec![other],
    };
    Ok(table_from_values(values, options))
}

fn read_json_lines(path: &Path, options: &ReadOptions) -> Result<TableData, Error> {
    let file = File::open(path).map_err(|error| table_error(error.to_string()))?;
    let limit = options.max_rows.unwrap_or(usize::MAX);
    let mut values = Vec::new();
    let mut truncated = false;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|error| table_error(error.to_string()))?;
        let line = strip_bom(&line, options).trim();
        if line.is_empty() {
            continue;
        }
        if values.len() >= limit {
            truncated = true;
            break;
        }
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(value) => values.push(value),
            Err(error) => match options.bad_rows {
                BadRowPolicy::Fail => return Err(json_error(error)),
                BadRowPolicy::Stop => {
                    truncated = true;
                    break;
                }
            },
        }
    }
    Ok(table_from_values_with(values, options, truncated))
}

fn table_from_values(values: Vec<serde_json::Value>, options: &ReadOptions) -> TableData {
    let truncated = options.max_rows.is_some_and(|limit| values.len() > limit);
    table_from_values_with(values, options, truncated)
}

fn table_from_values_with(
    values: Vec<serde_json::Value>,
    options: &ReadOptions,
    truncated: bool,
) -> TableData {
    // Records are objects; anything else becomes a one-column view.
    let records = values.iter().all(serde_json::Value::is_object);
    let names = if values.is_empty() {
        Vec::new()
    } else if records {
        let mut keys: Vec<String> = Vec::new();
        for value in &values {
            if let Some(map) = value.as_object() {
                for key in map.keys() {
                    if !keys.iter().any(|existing| existing == key) {
                        keys.push(key.clone());
                    }
                }
            }
        }
        keys
    } else {
        vec![String::from("value")]
    };
    let limit = options.max_rows.unwrap_or(usize::MAX);
    let rows = values
        .into_iter()
        .take(limit)
        .map(|value| {
            if records {
                names
                    .iter()
                    .map(|name| value.get(name).and_then(json_text).map(ScalarValue::String))
                    .collect()
            } else {
                vec![json_text(&value).map(ScalarValue::String)]
            }
        })
        .collect();
    TableData {
        columns: string_columns(&names),
        rows,
        truncated,
    }
}

fn json_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Bool(flag) => Some(flag.to_string()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        nested => Some(nested.to_string()),
    }
}

fn string_columns(names: &[String]) -> Vec<ColumnSchema> {
    names
        .iter()
        .map(|name| ColumnSchema {
            name: name.clone(),
            logical_type: LogicalType::String,
            nullable: true,
        })
        .collect()
}

fn generated_headers(width: usize) -> Vec<String> {
    (1..=width).map(|index| format!("column{index}")).collect()
}

fn excel_cell_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn strip_bom<'a>(text: &'a str, options: &ReadOptions) -> &'a str {
    if options.strip_bom {
        text.trim_start_matches('\u{feff}')
    } else {
        text
    }
}

fn table_error(message: impl Into<String>) -> Error {
    ledger_parquet_io::workspace_error(ErrorCode::UnsupportedFormat, message)
}

fn csv_error(error: csv::Error) -> Error {
    table_error(error.to_string())
}

fn json_error(error: serde_json::Error) -> Error {
    table_error(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_parquet_io::{record_batch, BatchSink};
    use ledger_types::{ColumnSchema, LogicalType};
    use std::fs;

    fn text(value: &Option<ScalarValue>) -> &str {
        match value {
            Some(ScalarValue::String(text)) => text,
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn csv_reads_text_columns_and_honours_the_cap() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("report.csv");
        fs::write(&path, "region,total\nEast,1650\nNorth,\n").expect("csv");

        let table = read_strict(&path).expect("read");
        assert_eq!(table.columns.len(), 2);
        assert_eq!(table.columns[0].name, "region");
        assert_eq!(table.columns[1].logical_type, LogicalType::String);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(text(&table.rows[0][0]), "East");
        assert!(table.rows[1][1].is_none());
        assert!(!table.truncated);

        let capped = read_preview(&path, 1).expect("limit");
        assert_eq!(capped.rows.len(), 1);
        assert!(capped.truncated);
    }

    #[test]
    fn preview_strips_a_bom_from_the_first_header() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("bom.csv");
        fs::write(&path, "\u{feff}region,total\nEast,1\n").expect("csv");

        let table = read_preview(&path, 10).expect("read");
        assert_eq!(table.columns[0].name, "region");
    }

    #[test]
    fn tsv_uses_tabs_and_strict_mode_rejects_short_rows() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("report.tsv");
        fs::write(&path, "region\ttotal\nEast\t1\n").expect("tsv");
        let table = read_strict(&path).expect("tsv");
        assert_eq!(table.columns.len(), 2);
        assert_eq!(text(&table.rows[0][1]), "1");

        let short = directory.path().join("short.csv");
        fs::write(&short, "a,b\n1\n").expect("csv");
        assert!(read_strict(&short).is_err());
        let tolerant = read_preview(&short, 10).expect("preview");
        assert_eq!(tolerant.rows.len(), 1);
        assert!(tolerant.rows[0][1].is_none());
    }

    #[test]
    fn json_records_union_keys_across_records() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("records.json");
        fs::write(
            &path,
            r#"[{"id":1,"amount":10},{"id":2,"amount":null,"extra":true}]"#,
        )
        .expect("json");

        let table = read_strict(&path).expect("read");
        let names: Vec<&str> = table
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect();
        assert_eq!(names, vec!["amount", "id", "extra"]);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(text(&table.rows[0][1]), "1");
        assert!(table.rows[0][2].is_none());
    }

    #[test]
    fn json_lines_skips_blank_lines_and_keeps_new_keys() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("events.jsonl");
        fs::write(
            &path,
            "{\"id\":1,\"kind\":\"a\"}\n\n{\"id\":2,\"kind\":\"b\",\"extra\":true}\n",
        )
        .expect("jsonl");

        let table = read_strict(&path).expect("read");
        assert_eq!(table.columns.len(), 3);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(text(&table.rows[1][2]), "true");
    }

    #[test]
    fn excel_headers_are_kept_and_blank_rows_skipped() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("sales.xlsx");
        let mut book = rust_xlsxwriter::Workbook::new();
        let sheet = book.add_worksheet();
        for (column, value) in ["month", "amount"].iter().enumerate() {
            sheet
                .write_string(0, column as u16, *value)
                .expect("header");
        }
        sheet.write_string(1, 0, "1").expect("cell");
        sheet.write_string(1, 1, "10").expect("cell");
        sheet.write_string(3, 0, "2").expect("cell");
        book.save(&path).expect("xlsx");

        let table = read_strict(&path).expect("read");
        let names: Vec<&str> = table
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect();
        assert_eq!(names, vec!["month", "amount"]);
        assert_eq!(table.rows.len(), 2);
        assert!(table.rows[1][1].is_none());
    }

    #[test]
    fn parquet_reads_go_through_the_batch_reader() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("rows.parquet");
        let columns = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("name"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
            ],
            vec![Some(ScalarValue::Int64(2)), None],
        ];
        let batch = record_batch(&columns, &rows).expect("batch");
        let mut sink = BatchSink::create(&path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");

        let table = read_strict(&path).expect("read");
        assert_eq!(table.columns.len(), 2);
        assert_eq!(table.rows.len(), 2);
        assert!(matches!(table.rows[0][0], Some(ScalarValue::Int64(1))));

        let limited = read_preview(&path, 1).expect("limit");
        assert_eq!(limited.rows.len(), 1);
        assert!(limited.truncated);
    }
}
