//! Parquet batch primitives shared by the control plane, the connector host
//! and the query worker (ADR-011, ADR-015).
//!
//! This crate writes and reads canonical Parquet and computes the logical
//! hash of a batch; it never executes SQL (ADR-012) and never touches the
//! workspace layout.

use std::cmp::Ordering;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, BinaryArray, BinaryBuilder, BooleanArray, BooleanBuilder, Date32Array,
    Date32Builder, Decimal128Array, Decimal128Builder, Float64Array, Float64Builder, Int64Array,
    Int64Builder, RecordBatch, StringArray, StringBuilder, TimestampMicrosecondArray,
    TimestampMicrosecondBuilder,
};
use arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use calamine::{open_workbook_auto, Data, Reader};
use ledger_codes::ErrorCode;
use ledger_core::{
    schema_hash, ColumnSchema, DatasetHasher, EncodingError, LogicalType, ScalarValue,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;

pub type Row = Vec<Option<ScalarValue>>;

/// Failure of one batch operation.
///
/// `Data` carries a shared ingestion code so callers can persist it or put it
/// on the wire unchanged; `Io` is the only failure that has no code of its own
/// and is reported as `INTERNAL` when one is required.
#[derive(Debug, thiserror::Error)]
pub enum BatchError {
    #[error("{message}")]
    Data { code: ErrorCode, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl BatchError {
    pub fn code(&self) -> ErrorCode {
        match self {
            BatchError::Data { code, .. } => *code,
            BatchError::Io(_) => ErrorCode::Internal,
        }
    }

    pub fn message(&self) -> String {
        self.to_string()
    }
}

pub fn data_error(code: ErrorCode, message: impl Into<String>) -> BatchError {
    BatchError::Data {
        code,
        message: message.into(),
    }
}

fn ensure_dir(path: &Path) -> Result<(), BatchError> {
    std::fs::create_dir_all(path)?;
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, BatchError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Map one logical type to its canonical Arrow type.
pub fn arrow_type(logical_type: &LogicalType) -> Result<DataType, BatchError> {
    Ok(match logical_type {
        LogicalType::Boolean => DataType::Boolean,
        LogicalType::Int64 => DataType::Int64,
        LogicalType::Double => DataType::Float64,
        LogicalType::Decimal { precision, scale } => {
            if *precision == 0 || *precision > 38 {
                return Err(data_error(
                    ErrorCode::TypeOutOfRange,
                    "decimal precision must be between 1 and 38",
                ));
            }
            let scale = i8::try_from(*scale).map_err(|_| {
                data_error(ErrorCode::TypeOutOfRange, "decimal scale is out of range")
            })?;
            DataType::Decimal128(*precision as u8, scale)
        }
        LogicalType::String => DataType::Utf8,
        LogicalType::Binary => DataType::Binary,
        LogicalType::Date => DataType::Date32,
        LogicalType::TimestampWithTimezone => {
            DataType::Timestamp(TimeUnit::Microsecond, Some(Arc::from("UTC")))
        }
        LogicalType::TimestampWithoutTimezone => DataType::Timestamp(TimeUnit::Microsecond, None),
    })
}

/// Arrow schema written for an extraction batch or a diff result.
pub fn arrow_schema(columns: &[ColumnSchema]) -> Result<Schema, BatchError> {
    let fields = columns
        .iter()
        .map(|column| {
            Ok(Field::new(
                &column.name,
                arrow_type(&column.logical_type)?,
                column.nullable,
            ))
        })
        .collect::<Result<Vec<_>, BatchError>>()?;
    Ok(Schema::new(fields))
}

/// Reverse mapping used when reading an input; rejects anything that is not a
/// canonical ADR-015 type (implementation spec §6.1).
pub fn columns_from_arrow(schema: &Schema) -> Result<Vec<ColumnSchema>, BatchError> {
    schema
        .fields()
        .iter()
        .map(|field| {
            let logical_type = match field.data_type() {
                DataType::Boolean => LogicalType::Boolean,
                DataType::Int64 => LogicalType::Int64,
                DataType::Float64 => LogicalType::Double,
                DataType::Decimal128(precision, scale) => LogicalType::Decimal {
                    precision: *precision as u32,
                    scale: *scale as i32,
                },
                DataType::Utf8 => LogicalType::String,
                DataType::Binary => LogicalType::Binary,
                DataType::Date32 => LogicalType::Date,
                DataType::Timestamp(TimeUnit::Microsecond, Some(zone))
                    if zone.as_ref() == "UTC" =>
                {
                    LogicalType::TimestampWithTimezone
                }
                DataType::Timestamp(TimeUnit::Microsecond, None) => {
                    LogicalType::TimestampWithoutTimezone
                }
                DataType::Int8
                | DataType::Int16
                | DataType::Int32
                | DataType::UInt8
                | DataType::UInt16
                | DataType::UInt32
                | DataType::UInt64
                | DataType::Float16
                | DataType::Float32
                | DataType::LargeUtf8
                | DataType::LargeBinary
                | DataType::Timestamp(_, _) => {
                    return Err(data_error(
                        ErrorCode::UnsupportedFormat,
                        format!("column `{}` is not normalized", field.name()),
                    ))
                }
                _ => {
                    return Err(data_error(
                        ErrorCode::UnsupportedType,
                        format!("column `{}` has an unsupported type", field.name()),
                    ))
                }
            };
            Ok(ColumnSchema {
                name: field.name().clone(),
                logical_type,
                nullable: field.is_nullable(),
            })
        })
        .collect()
}

/// Schema recorded in one Parquet file, read without materializing rows.
///
/// The connector host uses this to report the schema it actually wrote
/// (implementation spec §5.3).
pub fn read_schema(path: &Path) -> Result<Vec<ColumnSchema>, BatchError> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    columns_from_arrow(builder.schema())
}

/// Number of rows recorded in one Parquet file, read from the footer metadata
/// without materializing rows.
pub fn num_rows(path: &Path) -> Result<u64, BatchError> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let rows: i64 = builder
        .metadata()
        .row_groups()
        .iter()
        .map(|group| group.num_rows())
        .sum();
    Ok(rows as u64)
}

/// Summary of one finished Parquet file.
#[derive(Debug, Clone)]
pub struct BatchSummary {
    pub path: PathBuf,
    pub sha256: String,
    pub row_count: u64,
    pub bytes: u64,
}

/// Streams Arrow batches into one Parquet file (implementation spec §5).
pub struct BatchSink {
    path: PathBuf,
    schema: Arc<Schema>,
    writer: Option<ArrowWriter<File>>,
    row_count: u64,
    max_rows: Option<u64>,
}

impl BatchSink {
    pub fn create(path: &Path, columns: &[ColumnSchema]) -> Result<Self, BatchError> {
        Self::create_with_max_rows(path, columns, None)
    }

    /// Creates a sink that rejects any batch which would push the file above
    /// `max_rows`, before that batch is written (implementation spec §5.2).
    pub fn create_with_max_rows(
        path: &Path,
        columns: &[ColumnSchema],
        max_rows: Option<u64>,
    ) -> Result<Self, BatchError> {
        if let Some(parent) = path.parent() {
            ensure_dir(parent)?;
        }
        let schema = Arc::new(arrow_schema(columns)?);
        let properties = WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .build();
        let writer = ArrowWriter::try_new(File::create(path)?, schema.clone(), Some(properties))
            .map_err(|error| data_error(ErrorCode::Internal, error.to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            schema,
            writer: Some(writer),
            row_count: 0,
            max_rows,
        })
    }

    pub fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    pub fn write(&mut self, batch: &RecordBatch) -> Result<(), BatchError> {
        if batch.schema().fields() != self.schema.fields() {
            return Err(data_error(
                ErrorCode::SchemaMismatch,
                "batch schema does not match the declared schema",
            ));
        }
        if let Some(max_rows) = self.max_rows {
            let incoming = batch.num_rows() as u64;
            if self.row_count.saturating_add(incoming) > max_rows {
                return Err(data_error(
                    ErrorCode::TooLarge,
                    format!(
                        "batch would exceed the {max_rows} row cap ({} rows already written, \
                         {incoming} incoming)",
                        self.row_count
                    ),
                ));
            }
        }
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| data_error(ErrorCode::Internal, "sink already finished"))?;
        writer
            .write(batch)
            .map_err(|error| data_error(ErrorCode::Internal, error.to_string()))?;
        self.row_count += batch.num_rows() as u64;
        Ok(())
    }

    pub fn finish(mut self) -> Result<BatchSummary, BatchError> {
        let writer = self
            .writer
            .take()
            .ok_or_else(|| data_error(ErrorCode::Internal, "sink already finished"))?;
        writer
            .close()
            .map_err(|error| data_error(ErrorCode::Internal, error.to_string()))?;
        let bytes = std::fs::metadata(&self.path)?.len();
        let sha256 = hash_file(&self.path)?;
        Ok(BatchSummary {
            path: self.path,
            sha256,
            row_count: self.row_count,
            bytes,
        })
    }
}

/// Builds a record batch from normalized rows, used by connectors and by the
/// diff result writer.
pub fn record_batch(columns: &[ColumnSchema], rows: &[Row]) -> Result<RecordBatch, BatchError> {
    let schema = Arc::new(arrow_schema(columns)?);
    let arrays = columns
        .iter()
        .enumerate()
        .map(|(index, column)| build_array(column, index, rows))
        .collect::<Result<Vec<ArrayRef>, BatchError>>()?;
    RecordBatch::try_new(schema, arrays)
        .map_err(|error| data_error(ErrorCode::SchemaMismatch, error.to_string()))
}

fn build_array(column: &ColumnSchema, index: usize, rows: &[Row]) -> Result<ArrayRef, BatchError> {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let value = row.get(index).ok_or_else(|| {
            data_error(
                ErrorCode::SchemaMismatch,
                "row width does not match the schema",
            )
        })?;
        values.push(value.as_ref());
    }
    let type_mismatch = || {
        data_error(
            ErrorCode::TypeMismatch,
            "value does not match the column type",
        )
    };

    macro_rules! primitive {
        ($builder:expr, $variant:ident) => {{
            let mut builder = $builder;
            for value in &values {
                match value {
                    None => builder.append_null(),
                    Some(ScalarValue::$variant(value)) => builder.append_value(*value),
                    _ => return Err(type_mismatch()),
                }
            }
            Arc::new(builder.finish()) as ArrayRef
        }};
    }

    Ok(match &column.logical_type {
        LogicalType::Boolean => primitive!(BooleanBuilder::new(), Boolean),
        LogicalType::Int64 => primitive!(Int64Builder::new(), Int64),
        LogicalType::Double => primitive!(Float64Builder::new(), Double),
        LogicalType::Date => primitive!(Date32Builder::new(), Date),
        LogicalType::TimestampWithTimezone => primitive!(
            TimestampMicrosecondBuilder::new().with_timezone("UTC"),
            TimestampWithTimezone
        ),
        LogicalType::TimestampWithoutTimezone => {
            primitive!(TimestampMicrosecondBuilder::new(), TimestampWithoutTimezone)
        }
        LogicalType::Decimal { precision, scale } => {
            let mut builder = Decimal128Builder::new()
                .with_precision_and_scale(*precision as u8, *scale as i8)
                .map_err(|error| data_error(ErrorCode::TypeOutOfRange, error.to_string()))?;
            for value in &values {
                match value {
                    None => builder.append_null(),
                    Some(ScalarValue::Decimal { unscaled, .. }) => builder.append_value(*unscaled),
                    _ => return Err(type_mismatch()),
                }
            }
            Arc::new(builder.finish()) as ArrayRef
        }
        LogicalType::String => {
            let mut builder = StringBuilder::new();
            for value in &values {
                match value {
                    None => builder.append_null(),
                    Some(ScalarValue::String(value)) => builder.append_value(value),
                    _ => return Err(type_mismatch()),
                }
            }
            Arc::new(builder.finish()) as ArrayRef
        }
        LogicalType::Binary => {
            let mut builder = BinaryBuilder::new();
            for value in &values {
                match value {
                    None => builder.append_null(),
                    Some(ScalarValue::Binary(value)) => builder.append_value(value),
                    _ => return Err(type_mismatch()),
                }
            }
            Arc::new(builder.finish()) as ArrayRef
        }
    })
}

pub fn read_table(path: &Path) -> Result<(Vec<ColumnSchema>, Vec<Row>), BatchError> {
    let (columns, rows, _) = read_table_limit(path, usize::MAX)?;
    Ok((columns, rows))
}

/// Reads at most `max_rows` rows and reports whether the file held more.
///
/// Previews use this so a large batch never materializes in memory.
pub fn read_table_limit(
    path: &Path,
    max_rows: usize,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError> {
    read_table_with(path, max_rows, BadRow::Fail)
}

/// Like [`read_table_limit`], but a malformed delimited record ends the read
/// instead of failing it. Display and sampling paths use this so one bad row
/// never hides the rest of a file.
pub fn read_table_preview(
    path: &Path,
    max_rows: usize,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError> {
    read_table_with(path, max_rows, BadRow::Stop)
}

/// How a reader treats a malformed delimited record.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BadRow {
    /// Fail the whole read: diff and extraction need every row.
    Fail,
    /// Stop at the first bad record and mark the table truncated.
    Stop,
}

fn read_table_with(
    path: &Path,
    max_rows: usize,
    bad_row: BadRow,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(extension)
            if extension.eq_ignore_ascii_case("csv") || extension.eq_ignore_ascii_case("tsv") =>
        {
            let delimiter = if extension.eq_ignore_ascii_case("tsv") {
                b'\t'
            } else {
                b','
            };
            return read_csv_table(path, max_rows, delimiter, bad_row);
        }
        Some(extension)
            if extension.eq_ignore_ascii_case("xlsx") || extension.eq_ignore_ascii_case("xls") =>
        {
            return read_excel_table(path, max_rows);
        }
        _ => {}
    }
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let columns = columns_from_arrow(builder.schema())?;
    // One extra row distinguishes "exactly max_rows" from "truncated".
    let bound = max_rows.saturating_add(1);
    let reader = builder
        .with_limit(bound)
        .build()
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let mut rows = Vec::new();
    for batch in reader {
        let batch =
            batch.map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
        for index in 0..batch.num_rows() {
            let mut row = Vec::with_capacity(columns.len());
            for (column, array) in columns.iter().zip(batch.columns()) {
                row.push(scalar_at(array, index, &column.logical_type)?);
            }
            rows.push(row);
        }
    }
    let truncated = rows.len() > max_rows;
    rows.truncate(max_rows);
    Ok((columns, rows, truncated))
}

/// Reads a delimited text file as a table of text columns.
///
/// Diff compares workspace files before they ever enter the batch pipeline, so
/// CSV/TSV inputs are read with text columns instead of being re-encoded.
fn read_csv_table(
    path: &Path,
    max_rows: usize,
    delimiter: u8,
    bad_row: BadRow,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_path(path)
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let headers = reader
        .headers()
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?
        .clone();
    let columns = headers
        .iter()
        .enumerate()
        .map(|(index, name)| ColumnSchema {
            name: if index == 0 {
                name.trim_start_matches('\u{feff}').to_string()
            } else {
                name.to_string()
            },
            logical_type: LogicalType::String,
            nullable: true,
        })
        .collect::<Vec<_>>();

    let mut rows = Vec::new();
    let mut truncated = false;
    for record in reader.records() {
        if rows.len() > max_rows {
            truncated = true;
            break;
        }
        let record = match record {
            Ok(record) => record,
            Err(_) if bad_row == BadRow::Stop => {
                truncated = true;
                break;
            }
            Err(error) => return Err(data_error(ErrorCode::UnsupportedFormat, error.to_string())),
        };
        let mut row = Vec::with_capacity(columns.len());
        for index in 0..columns.len() {
            let value = record.get(index).unwrap_or_default();
            row.push(if value.is_empty() {
                None
            } else {
                Some(ScalarValue::String(value.to_string()))
            });
        }
        rows.push(row);
    }
    if rows.len() > max_rows {
        truncated = true;
        rows.truncate(max_rows);
    }
    Ok((columns, rows, truncated))
}

/// Reads the first worksheet of an Excel workbook as a table of text columns.
fn read_excel_table(
    path: &Path,
    max_rows: usize,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), BatchError> {
    let mut workbook = open_workbook_auto(path)
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| {
            data_error(
                ErrorCode::UnsupportedFormat,
                String::from("Excel 没有可读工作表"),
            )
        })?
        .map_err(|error| data_error(ErrorCode::UnsupportedFormat, error.to_string()))?;

    let mut sheet_rows = range.rows();
    let mut headers = match sheet_rows.next() {
        Some(row) => row.iter().map(excel_cell_text).collect::<Vec<_>>(),
        None => Vec::new(),
    };
    while headers
        .last()
        .is_some_and(|header| header.trim().is_empty())
    {
        headers.pop();
    }
    if headers.is_empty() {
        return Err(data_error(
            ErrorCode::UnsupportedFormat,
            String::from("Excel 第一张工作表没有表头"),
        ));
    }
    let width = headers.len();
    let columns = headers
        .iter()
        .map(|name| ColumnSchema {
            name: name.clone(),
            logical_type: LogicalType::String,
            nullable: true,
        })
        .collect::<Vec<_>>();

    let mut rows = Vec::new();
    let mut truncated = false;
    for row in sheet_rows {
        if rows.len() > max_rows {
            truncated = true;
            break;
        }
        let mut cells = row.iter().map(excel_cell_text).collect::<Vec<_>>();
        while cells.last().is_some_and(|cell| cell.trim().is_empty()) {
            cells.pop();
        }
        cells.truncate(width);
        cells.resize(width, String::new());
        rows.push(
            cells
                .into_iter()
                .map(|cell| {
                    if cell.is_empty() {
                        None
                    } else {
                        Some(ScalarValue::String(cell))
                    }
                })
                .collect(),
        );
    }
    if rows.len() > max_rows {
        truncated = true;
        rows.truncate(max_rows);
    }
    Ok((columns, rows, truncated))
}

fn excel_cell_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn scalar_at(
    array: &ArrayRef,
    index: usize,
    logical_type: &LogicalType,
) -> Result<Option<ScalarValue>, BatchError> {
    if array.is_null(index) {
        return Ok(None);
    }
    let value = match logical_type {
        LogicalType::Boolean => ScalarValue::Boolean(downcast::<BooleanArray>(array)?.value(index)),
        LogicalType::Int64 => ScalarValue::Int64(downcast::<Int64Array>(array)?.value(index)),
        LogicalType::Double => ScalarValue::Double(downcast::<Float64Array>(array)?.value(index)),
        LogicalType::Decimal { scale, .. } => ScalarValue::Decimal {
            unscaled: downcast::<Decimal128Array>(array)?.value(index),
            scale: *scale,
        },
        LogicalType::String => {
            ScalarValue::String(downcast::<StringArray>(array)?.value(index).to_string())
        }
        LogicalType::Binary => {
            ScalarValue::Binary(downcast::<BinaryArray>(array)?.value(index).to_vec())
        }
        LogicalType::Date => ScalarValue::Date(downcast::<Date32Array>(array)?.value(index)),
        LogicalType::TimestampWithTimezone => ScalarValue::TimestampWithTimezone(
            downcast::<TimestampMicrosecondArray>(array)?.value(index),
        ),
        LogicalType::TimestampWithoutTimezone => ScalarValue::TimestampWithoutTimezone(
            downcast::<TimestampMicrosecondArray>(array)?.value(index),
        ),
    };
    Ok(Some(value))
}

fn downcast<T: 'static>(array: &ArrayRef) -> Result<&T, BatchError> {
    array.as_any().downcast_ref::<T>().ok_or_else(|| {
        data_error(
            ErrorCode::UnsupportedFormat,
            "column array type does not match the schema",
        )
    })
}

fn encoding_error(error: EncodingError) -> BatchError {
    match error {
        EncodingError::DuplicateColumn(name) => data_error(
            ErrorCode::SchemaMismatch,
            format!("duplicate column `{name}`"),
        ),
        EncodingError::DuplicateKeyColumn(name) => data_error(
            ErrorCode::DuplicateKey,
            format!("duplicate key column `{name}`"),
        ),
        EncodingError::TypeMismatch | EncodingError::ScaleMismatch => data_error(
            ErrorCode::TypeMismatch,
            "value does not match the column type",
        ),
        EncodingError::RowWidth => data_error(ErrorCode::SchemaMismatch, "row width mismatch"),
        EncodingError::InvalidSchemaHash => data_error(ErrorCode::Internal, "invalid schema hash"),
    }
}

/// Hash of one extraction batch: rows sorted by the canonical key order, which
/// is the normalized primary key or, for keyless batches, every column
/// (ADR-011).
pub fn compute_logical_hash(
    path: &Path,
    columns: &[ColumnSchema],
    key_columns: &[String],
) -> Result<String, BatchError> {
    let (read_columns, rows) = read_table(path)?;
    if !same_columns(columns, &read_columns) {
        return Err(data_error(
            ErrorCode::SchemaMismatch,
            "file schema does not match the declared schema",
        ));
    }
    logical_hash_rows(columns, key_columns, &rows)
}

/// Hash of rows that were read from one or more shards of the same batch.
pub fn logical_hash_rows(
    columns: &[ColumnSchema],
    key_columns: &[String],
    rows: &[Row],
) -> Result<String, BatchError> {
    let key_indices = key_indices(columns, key_columns)?;

    if !key_indices.is_empty() {
        for row in rows {
            if key_indices
                .iter()
                .any(|index| row.get(*index).map(Option::is_none).unwrap_or(true))
            {
                return Err(data_error(ErrorCode::NullKey, "key column contains NULL"));
            }
        }
    }

    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|left, right| compare_rows(&rows[*left], &rows[*right], &key_indices));

    if !key_indices.is_empty() {
        for pair in order.windows(2) {
            if keys_equal(&rows[pair[0]], &rows[pair[1]], &key_indices) {
                return Err(data_error(ErrorCode::DuplicateKey, "key is not unique"));
            }
        }
    }

    let hash = schema_hash(columns).map_err(encoding_error)?;
    let types: Vec<LogicalType> = columns
        .iter()
        .map(|column| column.logical_type.clone())
        .collect();
    let mut hasher = DatasetHasher::new(&hash, rows.len() as u64).map_err(encoding_error)?;
    for index in order {
        let values: Vec<Option<&ScalarValue>> =
            rows[index].iter().map(|value| value.as_ref()).collect();
        hasher.push_row(&types, &values).map_err(encoding_error)?;
    }
    Ok(hasher.finish())
}

fn key_indices(columns: &[ColumnSchema], key_columns: &[String]) -> Result<Vec<usize>, BatchError> {
    if key_columns.is_empty() {
        let mut indices: Vec<usize> = (0..columns.len()).collect();
        indices.sort_by(|left, right| {
            columns[*left]
                .name
                .as_bytes()
                .cmp(columns[*right].name.as_bytes())
        });
        return Ok(indices);
    }
    key_columns
        .iter()
        .map(|key| {
            columns
                .iter()
                .position(|column| &column.name == key)
                .ok_or_else(|| {
                    data_error(
                        ErrorCode::MissingKeyColumn,
                        format!("key column `{key}` is missing"),
                    )
                })
        })
        .collect()
}

fn compare_rows(left: &Row, right: &Row, indices: &[usize]) -> Ordering {
    for index in indices {
        let ordering = match (&left[*index], &right[*index]) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => left.canonical_cmp(right),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

fn keys_equal(left: &Row, right: &Row, indices: &[usize]) -> bool {
    indices
        .iter()
        .all(|index| match (&left[*index], &right[*index]) {
            (Some(left), Some(right)) => left.value_eq(right),
            (None, None) => true,
            _ => false,
        })
}

fn same_columns(declared: &[ColumnSchema], actual: &[ColumnSchema]) -> bool {
    if declared.len() != actual.len() {
        return false;
    }
    declared.iter().all(|column| {
        actual
            .iter()
            .find(|other| other.name == column.name)
            .is_some_and(|other| other.logical_type == column.logical_type)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<ColumnSchema> {
        vec![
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
        ]
    }

    fn batch(ids: Vec<i64>, names: Vec<Option<&str>>) -> RecordBatch {
        let schema = Arc::new(arrow_schema(&columns()).expect("schema"));
        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids)),
                Arc::new(StringArray::from(names)),
            ],
        )
        .expect("batch")
    }

    fn write_rows(path: &Path, rows: Vec<RecordBatch>) {
        let mut sink = BatchSink::create(path, &columns()).expect("sink");
        for batch in rows {
            sink.write(&batch).expect("write");
        }
        sink.finish().expect("finish");
    }

    #[test]
    fn sink_round_trips_and_hashes_independently_of_physical_order() {
        let directory = tempfile::tempdir().expect("temp");
        let first = directory.path().join("first.parquet");
        let second = directory.path().join("second.parquet");
        write_rows(
            &first,
            vec![
                batch(vec![1, 2], vec![Some("a"), Some("b")]),
                batch(vec![3], vec![Some("c")]),
            ],
        );
        write_rows(
            &second,
            vec![
                batch(vec![3, 1], vec![Some("c"), Some("a")]),
                batch(vec![2], vec![Some("b")]),
            ],
        );

        let (read_columns, rows) = read_table(&first).expect("read");
        assert_eq!(read_columns.len(), 2);
        assert_eq!(rows.len(), 3);

        let hash_first =
            compute_logical_hash(&first, &columns(), &[String::from("id")]).expect("hash");
        let hash_second =
            compute_logical_hash(&second, &columns(), &[String::from("id")]).expect("hash");
        assert_eq!(hash_first, hash_second);
    }

    #[test]
    fn limited_reads_report_truncation() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("limited.parquet");
        write_rows(
            &path,
            vec![
                batch(vec![1, 2], vec![Some("a"), Some("b")]),
                batch(vec![3], vec![Some("c")]),
            ],
        );

        let (columns, rows, truncated) = read_table_limit(&path, 2).expect("truncated");
        assert_eq!(columns.len(), 2);
        assert_eq!(rows.len(), 2);
        assert!(truncated);

        let (_, rows, truncated) = read_table_limit(&path, 3).expect("exact");
        assert_eq!(rows.len(), 3);
        assert!(!truncated);

        let (_, rows, truncated) = read_table_limit(&path, 10).expect("all");
        assert_eq!(rows.len(), 3);
        assert!(!truncated);
    }

    #[test]
    fn reads_delimited_text_as_string_columns() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("report.csv");
        std::fs::write(&path, "region,total\nEast,1650\nNorth,\n").expect("csv");

        let (columns, rows) = read_table(&path).expect("read");
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].name, "region");
        assert_eq!(columns[1].logical_type, LogicalType::String);
        assert_eq!(rows.len(), 2);
        assert!(matches!(
            &rows[0][0],
            Some(ScalarValue::String(value)) if value == "East"
        ));
        assert!(rows[1][1].is_none());

        let (_, rows, truncated) = read_table_limit(&path, 1).expect("limit");
        assert_eq!(rows.len(), 1);
        assert!(truncated);
    }

    #[test]
    fn a_row_cap_rejects_the_batch_that_would_exceed_it() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("capped.parquet");
        let mut sink = BatchSink::create_with_max_rows(&path, &columns(), Some(2)).expect("sink");
        sink.write(&batch(vec![1], vec![Some("a")]))
            .expect("within the cap");
        let error = sink
            .write(&batch(vec![2, 3], vec![Some("b"), Some("c")]))
            .expect_err("above the cap");
        assert_eq!(error.code(), ErrorCode::TooLarge);

        let summary = sink.finish().expect("finish");
        assert_eq!(summary.row_count, 1);
        let (_, rows) = read_table(&path).expect("read");
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn non_canonical_arrow_types_are_rejected() {
        let schema = Schema::new(vec![Field::new("id", DataType::Int32, false)]);
        let error = columns_from_arrow(&schema).expect_err("rejected");
        assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    }

    #[test]
    fn nested_types_are_unsupported() {
        let schema = Schema::new(vec![Field::new(
            "items",
            DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
            true,
        )]);
        let error = columns_from_arrow(&schema).expect_err("rejected");
        assert_eq!(error.code(), ErrorCode::UnsupportedType);
    }

    #[test]
    fn null_and_duplicate_keys_are_rejected() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("keys.parquet");
        write_rows(&path, vec![batch(vec![1, 1], vec![Some("a"), Some("b")])]);
        let error =
            compute_logical_hash(&path, &columns(), &[String::from("id")]).expect_err("duplicate");
        assert_eq!(error.code(), ErrorCode::DuplicateKey);

        let null_path = directory.path().join("null.parquet");
        write_rows(&null_path, vec![batch(vec![1, 2], vec![Some("a"), None])]);
        let error = compute_logical_hash(&null_path, &columns(), &[String::from("name")])
            .expect_err("null");
        assert_eq!(error.code(), ErrorCode::NullKey);
    }

    #[test]
    fn keyless_hash_sorts_every_column() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("keyless.parquet");
        write_rows(&path, vec![batch(vec![2, 1], vec![Some("b"), Some("a")])]);
        let hash = compute_logical_hash(&path, &columns(), &[]).expect("hash");
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn hashing_rows_matches_hashing_the_same_file() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("rows.parquet");
        write_rows(&path, vec![batch(vec![2, 1], vec![Some("b"), Some("a")])]);
        let (_, rows) = read_table(&path).expect("read");
        let from_rows =
            logical_hash_rows(&columns(), &[String::from("id")], &rows).expect("rows hash");
        let from_file =
            compute_logical_hash(&path, &columns(), &[String::from("id")]).expect("file hash");
        assert_eq!(from_rows, from_file);
    }
}
