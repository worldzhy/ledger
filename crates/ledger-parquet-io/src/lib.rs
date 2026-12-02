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
use ledger_error_codes::ErrorCode;
use ledger_types::{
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
pub enum ParquetIoError {
    #[error("{message}")]
    Data { code: ErrorCode, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl ParquetIoError {
    pub fn code(&self) -> ErrorCode {
        match self {
            ParquetIoError::Data { code, .. } => *code,
            ParquetIoError::Io(_) => ErrorCode::Internal,
        }
    }

    pub fn message(&self) -> String {
        self.to_string()
    }
}

pub fn workspace_error(code: ErrorCode, message: impl Into<String>) -> ParquetIoError {
    ParquetIoError::Data {
        code,
        message: message.into(),
    }
}

fn ensure_dir(path: &Path) -> Result<(), ParquetIoError> {
    std::fs::create_dir_all(path)?;
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, ParquetIoError> {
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
pub fn arrow_type(logical_type: &LogicalType) -> Result<DataType, ParquetIoError> {
    Ok(match logical_type {
        LogicalType::Boolean => DataType::Boolean,
        LogicalType::Int64 => DataType::Int64,
        LogicalType::Double => DataType::Float64,
        LogicalType::Decimal { precision, scale } => {
            if *precision == 0 || *precision > 38 {
                return Err(workspace_error(
                    ErrorCode::TypeOutOfRange,
                    "decimal precision must be between 1 and 38",
                ));
            }
            let scale = i8::try_from(*scale).map_err(|_| {
                workspace_error(ErrorCode::TypeOutOfRange, "decimal scale is out of range")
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
pub fn arrow_schema(columns: &[ColumnSchema]) -> Result<Schema, ParquetIoError> {
    let fields = columns
        .iter()
        .map(|column| {
            Ok(Field::new(
                &column.name,
                arrow_type(&column.logical_type)?,
                column.nullable,
            ))
        })
        .collect::<Result<Vec<_>, ParquetIoError>>()?;
    Ok(Schema::new(fields))
}

/// Reverse mapping used when reading an input; rejects anything that is not a
/// canonical ADR-015 type (implementation spec §6.1).
pub fn columns_from_arrow(schema: &Schema) -> Result<Vec<ColumnSchema>, ParquetIoError> {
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
                    return Err(workspace_error(
                        ErrorCode::UnsupportedFormat,
                        format!("column `{}` is not normalized", field.name()),
                    ))
                }
                _ => {
                    return Err(workspace_error(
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
pub fn read_schema(path: &Path) -> Result<Vec<ColumnSchema>, ParquetIoError> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| workspace_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    columns_from_arrow(builder.schema())
}

/// Number of rows recorded in one Parquet file, read from the footer metadata
/// without materializing rows.
pub fn num_rows(path: &Path) -> Result<u64, ParquetIoError> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| workspace_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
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
///
/// The schema is normally declared up front (native connectors read a
/// catalogued resource whose shape the control plane already committed to).
/// A schema-on-read source — an MCP data tool over free-form SQL, where the
/// columns only exist once the statement runs — creates the sink undeclared
/// and calls [`BatchSink::declare_schema`] with the columns it observed.
pub struct BatchSink {
    path: PathBuf,
    schema: Option<Arc<Schema>>,
    writer: Option<ArrowWriter<File>>,
    row_count: u64,
    max_rows: Option<u64>,
}

impl BatchSink {
    pub fn create(path: &Path, columns: &[ColumnSchema]) -> Result<Self, ParquetIoError> {
        Self::create_with_max_rows(path, columns, None)
    }

    /// Creates a sink that rejects any batch which would push the file above
    /// `max_rows`, before that batch is written (implementation spec §5.2).
    pub fn create_with_max_rows(
        path: &Path,
        columns: &[ColumnSchema],
        max_rows: Option<u64>,
    ) -> Result<Self, ParquetIoError> {
        if let Some(parent) = path.parent() {
            ensure_dir(parent)?;
        }
        let schema = Arc::new(arrow_schema(columns)?);
        let writer = open_writer(path, schema.clone())?;
        Ok(Self {
            path: path.to_path_buf(),
            schema: Some(schema),
            writer: Some(writer),
            row_count: 0,
            max_rows,
        })
    }

    /// Creates a sink whose schema is not known yet: the file is opened by the
    /// first [`BatchSink::declare_schema`], so no write may precede it.
    pub fn create_undeclared(path: &Path, max_rows: Option<u64>) -> Result<Self, ParquetIoError> {
        if let Some(parent) = path.parent() {
            ensure_dir(parent)?;
        }
        Ok(Self {
            path: path.to_path_buf(),
            schema: None,
            writer: None,
            row_count: 0,
            max_rows,
        })
    }

    /// Declares the schema of an undeclared sink and opens the file.
    ///
    /// A sink that already has a schema keeps it: the caller's declaration is
    /// redundant, and [`BatchSink::write`] still rejects a mismatched batch.
    pub fn declare_schema(&mut self, columns: &[ColumnSchema]) -> Result<(), ParquetIoError> {
        if self.schema.is_some() {
            return Ok(());
        }
        let schema = Arc::new(arrow_schema(columns)?);
        let writer = open_writer(&self.path, schema.clone())?;
        self.schema = Some(schema);
        self.writer = Some(writer);
        Ok(())
    }

    pub fn schema(&self) -> Option<&Arc<Schema>> {
        self.schema.as_ref()
    }

    pub fn write(&mut self, batch: &RecordBatch) -> Result<(), ParquetIoError> {
        let declared = self.schema.as_ref().ok_or_else(|| {
            workspace_error(
                ErrorCode::InvalidRequest,
                "sink schema is undeclared; call declare_schema before the first write",
            )
        })?;
        if batch.schema().fields() != declared.fields() {
            return Err(workspace_error(
                ErrorCode::SchemaMismatch,
                "batch schema does not match the declared schema",
            ));
        }
        if let Some(max_rows) = self.max_rows {
            let incoming = batch.num_rows() as u64;
            if self.row_count.saturating_add(incoming) > max_rows {
                return Err(workspace_error(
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
            .ok_or_else(|| workspace_error(ErrorCode::Internal, "sink already finished"))?;
        writer
            .write(batch)
            .map_err(|error| workspace_error(ErrorCode::Internal, error.to_string()))?;
        self.row_count += batch.num_rows() as u64;
        Ok(())
    }

    pub fn finish(mut self) -> Result<BatchSummary, ParquetIoError> {
        let writer = self.writer.take().ok_or_else(|| {
            workspace_error(
                ErrorCode::InvalidRequest,
                "source declared no schema and wrote no rows; there is no batch to commit",
            )
        })?;
        writer
            .close()
            .map_err(|error| workspace_error(ErrorCode::Internal, error.to_string()))?;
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

/// Opens one Parquet writer for a declared schema.
fn open_writer(path: &Path, schema: Arc<Schema>) -> Result<ArrowWriter<File>, ParquetIoError> {
    let properties = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    ArrowWriter::try_new(File::create(path)?, schema, Some(properties))
        .map_err(|error| workspace_error(ErrorCode::Internal, error.to_string()))
}

/// Builds a record batch from normalized rows, used by connectors and by the
/// diff result writer.
pub fn record_batch(columns: &[ColumnSchema], rows: &[Row]) -> Result<RecordBatch, ParquetIoError> {
    let schema = Arc::new(arrow_schema(columns)?);
    let arrays = columns
        .iter()
        .enumerate()
        .map(|(index, column)| build_array(column, index, rows))
        .collect::<Result<Vec<ArrayRef>, ParquetIoError>>()?;
    RecordBatch::try_new(schema, arrays)
        .map_err(|error| workspace_error(ErrorCode::SchemaMismatch, error.to_string()))
}

fn build_array(
    column: &ColumnSchema,
    index: usize,
    rows: &[Row],
) -> Result<ArrayRef, ParquetIoError> {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        let value = row.get(index).ok_or_else(|| {
            workspace_error(
                ErrorCode::SchemaMismatch,
                "row width does not match the schema",
            )
        })?;
        values.push(value.as_ref());
    }
    let type_mismatch = || {
        workspace_error(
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
                .map_err(|error| workspace_error(ErrorCode::TypeOutOfRange, error.to_string()))?;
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

/// Reads every row of one canonical Parquet file.
pub fn read_table(path: &Path) -> Result<(Vec<ColumnSchema>, Vec<Row>), ParquetIoError> {
    let (columns, rows, _) = read_table_limit(path, usize::MAX)?;
    Ok((columns, rows))
}

/// Reads at most `max_rows` rows and reports whether the file held more.
///
/// Parquet only: other local formats belong to `ledger-table`, which delegates
/// this arm back here (ADR-018 decision four).
pub fn read_table_limit(
    path: &Path,
    max_rows: usize,
) -> Result<(Vec<ColumnSchema>, Vec<Row>, bool), ParquetIoError> {
    let file = File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|error| workspace_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let columns = columns_from_arrow(builder.schema())?;
    // One extra row distinguishes "exactly max_rows" from "truncated".
    let bound = max_rows.saturating_add(1);
    let reader = builder
        .with_limit(bound)
        .build()
        .map_err(|error| workspace_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
    let mut rows = Vec::new();
    for batch in reader {
        let batch = batch
            .map_err(|error| workspace_error(ErrorCode::UnsupportedFormat, error.to_string()))?;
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

fn scalar_at(
    array: &ArrayRef,
    index: usize,
    logical_type: &LogicalType,
) -> Result<Option<ScalarValue>, ParquetIoError> {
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

fn downcast<T: 'static>(array: &ArrayRef) -> Result<&T, ParquetIoError> {
    array.as_any().downcast_ref::<T>().ok_or_else(|| {
        workspace_error(
            ErrorCode::UnsupportedFormat,
            "column array type does not match the schema",
        )
    })
}

fn encoding_error(error: EncodingError) -> ParquetIoError {
    match error {
        EncodingError::DuplicateColumn(name) => workspace_error(
            ErrorCode::SchemaMismatch,
            format!("duplicate column `{name}`"),
        ),
        EncodingError::DuplicateKeyColumn(name) => workspace_error(
            ErrorCode::DuplicateKey,
            format!("duplicate key column `{name}`"),
        ),
        EncodingError::TypeMismatch | EncodingError::ScaleMismatch => workspace_error(
            ErrorCode::TypeMismatch,
            "value does not match the column type",
        ),
        EncodingError::RowWidth => workspace_error(ErrorCode::SchemaMismatch, "row width mismatch"),
        EncodingError::InvalidSchemaHash => {
            workspace_error(ErrorCode::Internal, "invalid schema hash")
        }
    }
}

/// Hash of one extraction batch: rows sorted by the canonical key order, which
/// is the normalized primary key or, for keyless batches, every column
/// (ADR-011).
pub fn compute_content_hash(
    path: &Path,
    columns: &[ColumnSchema],
    key_columns: &[String],
) -> Result<String, ParquetIoError> {
    let (read_columns, rows) = read_table(path)?;
    if !same_columns(columns, &read_columns) {
        return Err(workspace_error(
            ErrorCode::SchemaMismatch,
            "file schema does not match the declared schema",
        ));
    }
    content_hash_rows(columns, key_columns, &rows)
}

/// Hash of rows that were read from one or more shards of the same batch.
pub fn content_hash_rows(
    columns: &[ColumnSchema],
    key_columns: &[String],
    rows: &[Row],
) -> Result<String, ParquetIoError> {
    let key_indices = key_indices(columns, key_columns)?;

    if !key_indices.is_empty() {
        for row in rows {
            if key_indices
                .iter()
                .any(|index| row.get(*index).map(Option::is_none).unwrap_or(true))
            {
                return Err(workspace_error(
                    ErrorCode::NullKey,
                    "key column contains NULL",
                ));
            }
        }
    }

    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|left, right| compare_rows(&rows[*left], &rows[*right], &key_indices));

    if !key_indices.is_empty() {
        for pair in order.windows(2) {
            if keys_equal(&rows[pair[0]], &rows[pair[1]], &key_indices) {
                return Err(workspace_error(
                    ErrorCode::DuplicateKey,
                    "key is not unique",
                ));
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

fn key_indices(
    columns: &[ColumnSchema],
    key_columns: &[String],
) -> Result<Vec<usize>, ParquetIoError> {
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
                    workspace_error(
                        ErrorCode::MissingKeyColumn,
                        format!("key column `{key}` is missing"),
                    )
                })
        })
        .collect()
}

/// Compares two rows over the given column indices, treating NULL as the
/// greatest value so that ORDER BY semantics stay consistent across crates.
pub fn compare_rows(left: &Row, right: &Row, indices: &[usize]) -> Ordering {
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
mod tests;
