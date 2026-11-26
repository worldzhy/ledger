//! Restricted local SQL over explicitly declared tabular inputs.
//!
//! DuckDB is confined to this worker. User SQL is extracted and prepared through
//! the C API before the high-level client can execute intermediate statements.

use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use duckdb::arrow::array::{
    Array, ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, StringArray,
    TimestampMicrosecondArray, UInt16Array, UInt32Array, UInt8Array,
};
use duckdb::arrow::datatypes::DataType;
use duckdb::arrow::record_batch::RecordBatch;
use duckdb::{ffi, Connection};
use ledger_batch::{record_batch, BatchError, BatchSink, Row};
use ledger_codes::ErrorCode;
use ledger_core::{ColumnSchema, LogicalType, ScalarValue};

use ledger_query_protocol::{
    WorkerError, WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse,
};

const HARD_MAX_ROWS: u64 = 50_000;
static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Executes one read-only local query and writes a canonical Parquet result.
pub fn run(request: WorkerQueryRequest) -> Result<WorkerQueryResponse, WorkerError> {
    if request.sql.trim().is_empty() {
        return Err(failure(ErrorCode::InvalidRequest, "SQL must not be empty"));
    }
    let max_rows = request.max_rows.clamp(1, HARD_MAX_ROWS);
    let result_path = prepare_result_path(Path::new(&request.result_path))?;
    let mut output = OutputGuard::new(result_path);
    let staging = StagingDir::create(
        output
            .path
            .parent()
            .ok_or_else(|| failure(ErrorCode::InvalidRequest, "result path has no parent"))?,
    )?;
    let inputs = normalize_inputs(&request.inputs, staging.path())?;

    let mut raw = RawDatabase::open()?;
    raw.configure(&inputs)?;
    let result_types = raw.validate(&request.sql)?;
    raw.disconnect();

    // SAFETY: `raw` owns a live in-memory database and keeps it alive until
    // after this new connection has been dropped.
    let connection = unsafe { Connection::open_from_raw(raw.database) }
        .map_err(|error| query_failure("failed to reopen DuckDB", error))?;
    execute(
        &connection,
        &request.sql,
        &result_types,
        max_rows,
        &mut output,
    )
}

struct PreparedInput {
    alias: String,
    path: PathBuf,
}

fn normalize_inputs(
    inputs: &[WorkerQueryInput],
    staging: &Path,
) -> Result<Vec<PreparedInput>, WorkerError> {
    let mut aliases = HashSet::new();
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            validate_alias(&input.alias)?;
            if !aliases.insert(input.alias.to_ascii_lowercase()) {
                return Err(failure(
                    ErrorCode::InvalidRequest,
                    format!("duplicate input alias `{}`", input.alias),
                ));
            }
            let source = Path::new(&input.path);
            if !source.is_absolute() {
                return Err(failure(
                    ErrorCode::InvalidRequest,
                    format!("input path for `{}` must be absolute", input.alias),
                ));
            }
            let source = fs::canonicalize(source).map_err(|error| {
                failure(
                    ErrorCode::ResourceNotFound,
                    format!("cannot resolve input `{}`: {error}", input.alias),
                )
            })?;
            if !source.is_file() {
                return Err(failure(
                    ErrorCode::InvalidRequest,
                    format!("input `{}` is not a file", input.alias),
                ));
            }
            let parquet = source
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("parquet"));
            let path = if parquet {
                source
            } else {
                let destination = staging.join(format!("input-{index}.parquet"));
                normalize_table(&source, &destination)?;
                destination
            };
            Ok(PreparedInput {
                alias: input.alias.clone(),
                path,
            })
        })
        .collect()
}

fn validate_alias(alias: &str) -> Result<(), WorkerError> {
    let mut characters = alias.chars();
    let valid_first = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_');
    if !valid_first
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(failure(
            ErrorCode::InvalidRequest,
            format!("invalid input alias `{alias}`"),
        ));
    }
    Ok(())
}

fn normalize_table(source: &Path, destination: &Path) -> Result<(), WorkerError> {
    let table = ledger_table::read_strict(source).map_err(batch_failure)?;
    let batch = record_batch(&table.columns, &table.rows).map_err(batch_failure)?;
    let mut sink = BatchSink::create(destination, &table.columns).map_err(batch_failure)?;
    sink.write(&batch).map_err(batch_failure)?;
    sink.finish().map_err(batch_failure)?;
    Ok(())
}

fn leading_keyword_is(sql: &str, expected: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut index = 0;
    loop {
        while bytes
            .get(index)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            index += 1;
        }
        if bytes.get(index..index + 2) == Some(b"--") {
            index += 2;
            while bytes.get(index).is_some_and(|byte| *byte != b'\n') {
                index += 1;
            }
            continue;
        }
        if bytes.get(index..index + 2) == Some(b"/*") {
            index += 2;
            let mut depth = 1_usize;
            while depth > 0 {
                if bytes.get(index..index + 2) == Some(b"/*") {
                    depth += 1;
                    index += 2;
                } else if bytes.get(index..index + 2) == Some(b"*/") {
                    depth -= 1;
                    index += 2;
                } else if index < bytes.len() {
                    index += 1;
                } else {
                    return false;
                }
            }
            continue;
        }
        break;
    }
    let start = index;
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_alphabetic())
    {
        index += 1;
    }
    sql.get(start..index)
        .is_some_and(|keyword| keyword.eq_ignore_ascii_case(expected))
}

fn prepare_result_path(path: &Path) -> Result<PathBuf, WorkerError> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(failure(
            ErrorCode::InvalidRequest,
            "result path must be an absolute file path",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(failure(
                ErrorCode::WriteConflict,
                "result path already exists",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_failure("cannot inspect result path", error)),
    }
    let parent = path
        .parent()
        .ok_or_else(|| failure(ErrorCode::InvalidRequest, "result path has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| io_failure("cannot create result directory", error))?;
    let parent = fs::canonicalize(parent)
        .map_err(|error| io_failure("cannot resolve result directory", error))?;
    Ok(parent.join(path.file_name().expect("checked above")))
}

struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    fn create(parent: &Path) -> Result<Self, WorkerError> {
        for _ in 0..100 {
            let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".ledger-query-{}-{sequence}.staging",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(io_failure("cannot create query staging directory", error));
                }
            }
        }
        Err(failure(
            ErrorCode::Internal,
            "cannot allocate a unique query staging directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct OutputGuard {
    path: PathBuf,
    armed: bool,
}

impl OutputGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: false }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for OutputGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct RawDatabase {
    database: ffi::duckdb_database,
    connection: ffi::duckdb_connection,
}

impl RawDatabase {
    fn open() -> Result<Self, WorkerError> {
        let mut database = ptr::null_mut();
        // SAFETY: a null path requests an in-memory database and `database` is a
        // valid output pointer. Failure is checked before the handle is used.
        if unsafe { ffi::duckdb_open(ptr::null(), &mut database) } != ffi::DuckDBSuccess {
            return Err(failure(ErrorCode::Internal, "failed to open DuckDB"));
        }
        let mut raw = Self {
            database,
            connection: ptr::null_mut(),
        };
        // SAFETY: the database is live and `connection` is a valid output pointer.
        if unsafe { ffi::duckdb_connect(raw.database, &mut raw.connection) } != ffi::DuckDBSuccess {
            return Err(failure(ErrorCode::Internal, "failed to connect to DuckDB"));
        }
        Ok(raw)
    }

    fn configure(&self, inputs: &[PreparedInput]) -> Result<(), WorkerError> {
        self.execute_control("SET GLOBAL autoinstall_known_extensions = false")?;
        self.execute_control("SET GLOBAL autoload_known_extensions = false")?;
        let allowed = inputs
            .iter()
            .map(|input| sql_string(&input.path).map(|path| format!("'{path}'")))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        self.execute_control(&format!("SET GLOBAL allowed_paths = [{allowed}]"))?;
        for input in inputs {
            let path = sql_string(&input.path)?;
            self.execute_control(&format!(
                "CREATE VIEW \"{}\" AS SELECT * FROM read_parquet('{path}')",
                input.alias
            ))?;
        }
        self.execute_control("SET GLOBAL enable_external_access = false")?;
        self.execute_control("SET GLOBAL lock_configuration = true")
    }

    fn execute_control(&self, sql: &str) -> Result<(), WorkerError> {
        let sql = CString::new(sql)
            .map_err(|_| failure(ErrorCode::Internal, "controlled SQL contains a null byte"))?;
        // SAFETY: the connection and SQL string are live; the result is always
        // destroyed after DuckDB returns.
        unsafe {
            let mut result = std::mem::zeroed();
            let state = ffi::duckdb_query(self.connection, sql.as_ptr(), &mut result);
            let error = if state == ffi::DuckDBSuccess {
                None
            } else {
                Some(c_string(ffi::duckdb_result_error(&mut result)))
            };
            ffi::duckdb_destroy_result(&mut result);
            match error {
                Some(message) => Err(failure(ErrorCode::Internal, message)),
                None => Ok(()),
            }
        }
    }

    fn validate(&self, sql: &str) -> Result<Vec<LogicalType>, WorkerError> {
        // DuckDB reports PRAGMA as SELECT through the C metadata API. Reject its
        // leading token as a supplement to, never a replacement for, parsing.
        if leading_keyword_is(sql, "PRAGMA") {
            return Err(failure(
                ErrorCode::InvalidRequest,
                "PRAGMA statements are not allowed",
            ));
        }
        let sql = CString::new(sql)
            .map_err(|_| failure(ErrorCode::InvalidRequest, "SQL contains a null byte"))?;
        // SAFETY: all handles and strings are live. Extracted and prepared
        // statements are destroyed on every return path below.
        unsafe {
            let mut extracted = ptr::null_mut();
            let count =
                ffi::duckdb_extract_statements(self.connection, sql.as_ptr(), &mut extracted);
            if count == 0 {
                let message = c_string(ffi::duckdb_extract_statements_error(extracted));
                ffi::duckdb_destroy_extracted(&mut extracted);
                return Err(failure(ErrorCode::InvalidRequest, message));
            }
            if count != 1 {
                ffi::duckdb_destroy_extracted(&mut extracted);
                return Err(failure(
                    ErrorCode::InvalidRequest,
                    "exactly one SQL statement is allowed",
                ));
            }

            let mut prepared = ptr::null_mut();
            let state = ffi::duckdb_prepare_extracted_statement(
                self.connection,
                extracted,
                0,
                &mut prepared,
            );
            if state != ffi::DuckDBSuccess {
                let message = c_string(ffi::duckdb_prepare_error(prepared));
                ffi::duckdb_destroy_prepare(&mut prepared);
                ffi::duckdb_destroy_extracted(&mut extracted);
                return Err(failure(ErrorCode::InvalidRequest, message));
            }

            let result = validate_prepared(prepared);
            ffi::duckdb_destroy_prepare(&mut prepared);
            ffi::duckdb_destroy_extracted(&mut extracted);
            result
        }
    }

    fn disconnect(&mut self) {
        if !self.connection.is_null() {
            // SAFETY: this is the live raw connection owned by `self`.
            unsafe { ffi::duckdb_disconnect(&mut self.connection) };
        }
    }
}

impl Drop for RawDatabase {
    fn drop(&mut self) {
        self.disconnect();
        if !self.database.is_null() {
            // SAFETY: the high-level connection is declared after this owner and
            // therefore drops first; no raw connection remains at this point.
            unsafe { ffi::duckdb_close(&mut self.database) };
        }
    }
}

unsafe fn validate_prepared(
    prepared: ffi::duckdb_prepared_statement,
) -> Result<Vec<LogicalType>, WorkerError> {
    // SAFETY: the caller owns a successfully prepared statement until this
    // function returns; all logical type handles are destroyed locally.
    unsafe {
        if ffi::duckdb_prepared_statement_type(prepared)
            != ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_SELECT
        {
            return Err(failure(
                ErrorCode::InvalidRequest,
                "only a single read-only SELECT statement is allowed",
            ));
        }
        if ffi::duckdb_nparams(prepared) != 0 {
            return Err(failure(
                ErrorCode::InvalidRequest,
                "SQL parameters are not supported for local queries",
            ));
        }
        let count = ffi::duckdb_prepared_statement_column_count(prepared);
        (0..count)
            .map(|index| {
                let mut logical =
                    ffi::duckdb_prepared_statement_column_logical_type(prepared, index);
                let result = canonical_type(logical, index);
                ffi::duckdb_destroy_logical_type(&mut logical);
                result
            })
            .collect()
    }
}

fn canonical_type(
    logical: ffi::duckdb_logical_type,
    index: ffi::idx_t,
) -> Result<LogicalType, WorkerError> {
    // SAFETY: `logical` is a live handle returned by DuckDB and is destroyed by
    // the caller after this read-only inspection.
    let id = unsafe { ffi::duckdb_get_type_id(logical) };
    let unsupported = || {
        failure(
            ErrorCode::UnsupportedType,
            format!(
                "query result column {} has an unsupported DuckDB type",
                index + 1
            ),
        )
    };
    Ok(match id {
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_BOOLEAN => LogicalType::Boolean,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TINYINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_SMALLINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_INTEGER
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_BIGINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_UTINYINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_USMALLINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_UINTEGER => LogicalType::Int64,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_FLOAT | ffi::DUCKDB_TYPE_DUCKDB_TYPE_DOUBLE => {
            LogicalType::Double
        }
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_DECIMAL => {
            // SAFETY: the type id was just checked, so decimal metadata is valid.
            let precision = unsafe { ffi::duckdb_decimal_width(logical) } as u32;
            let scale = unsafe { ffi::duckdb_decimal_scale(logical) } as i32;
            if precision == 0 || precision > 38 || scale < 0 || scale > precision as i32 {
                return Err(failure(
                    ErrorCode::TypeOutOfRange,
                    format!(
                        "query result column {} has an invalid decimal type",
                        index + 1
                    ),
                ));
            }
            LogicalType::Decimal { precision, scale }
        }
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_VARCHAR => LogicalType::String,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_BLOB => LogicalType::Binary,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_DATE => LogicalType::Date,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TIMESTAMP => LogicalType::TimestampWithoutTimezone,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TIMESTAMP_TZ => LogicalType::TimestampWithTimezone,
        _ => return Err(unsupported()),
    })
}

fn execute(
    connection: &Connection,
    sql: &str,
    result_types: &[LogicalType],
    max_rows: u64,
    output: &mut OutputGuard,
) -> Result<WorkerQueryResponse, WorkerError> {
    let mut statement = connection
        .prepare(sql)
        .map_err(|error| query_failure("failed to prepare validated SQL", error))?;
    let mut stream = statement
        .stream_arrow([])
        .map_err(|error| query_failure("failed to execute local SQL", error))?;
    let arrow_schema = stream.get_schema();
    if arrow_schema.fields().len() != result_types.len() {
        return Err(failure(
            ErrorCode::Internal,
            "DuckDB result schema changed after validation",
        ));
    }
    let columns = arrow_schema
        .fields()
        .iter()
        .zip(result_types)
        .map(|(field, logical_type)| ColumnSchema {
            name: field.name().clone(),
            logical_type: logical_type.clone(),
            nullable: field.is_nullable(),
        })
        .collect::<Vec<_>>();

    output.arm();
    let mut sink = BatchSink::create(&output.path, &columns).map_err(batch_failure)?;
    let mut row_count = 0_u64;
    for batch in &mut stream {
        let batch =
            batch.map_err(|error| query_failure("failed to read local SQL result", error))?;
        let incoming = batch.num_rows() as u64;
        if row_count.saturating_add(incoming) > max_rows {
            return Err(failure(
                ErrorCode::TooLarge,
                format!("query result exceeds the {max_rows} row limit"),
            ));
        }
        if incoming == 0 {
            continue;
        }
        let rows = convert_batch(&batch, &columns)?;
        let batch = record_batch(&columns, &rows).map_err(batch_failure)?;
        sink.write(&batch).map_err(batch_failure)?;
        row_count += incoming;
    }
    let summary = sink.finish().map_err(batch_failure)?;
    output.disarm();
    Ok(WorkerQueryResponse {
        schema: columns,
        row_count: summary.row_count,
        bytes: summary.bytes,
        result_hash: summary.sha256,
    })
}

fn convert_batch(batch: &RecordBatch, columns: &[ColumnSchema]) -> Result<Vec<Row>, WorkerError> {
    if batch.num_columns() != columns.len() {
        return Err(failure(
            ErrorCode::SchemaMismatch,
            "DuckDB batch does not match the result schema",
        ));
    }
    let converted = batch
        .columns()
        .iter()
        .zip(columns)
        .map(|(array, column)| convert_column(array, column, batch.num_rows()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut rows = (0..batch.num_rows())
        .map(|_| Vec::with_capacity(columns.len()))
        .collect::<Vec<Row>>();
    for column in converted {
        for (row, value) in rows.iter_mut().zip(column) {
            row.push(value);
        }
    }
    Ok(rows)
}

fn convert_column(
    array: &ArrayRef,
    column: &ColumnSchema,
    rows: usize,
) -> Result<Vec<Option<ScalarValue>>, WorkerError> {
    macro_rules! values {
        ($array_type:ty, $convert:expr) => {{
            let typed = array
                .as_any()
                .downcast_ref::<$array_type>()
                .ok_or_else(|| {
                    failure(
                        ErrorCode::UnsupportedType,
                        format!("unexpected Arrow representation for `{}`", column.name),
                    )
                })?;
            (0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        Ok(None)
                    } else {
                        Ok(Some($convert(typed.value(row))))
                    }
                })
                .collect::<Result<Vec<_>, WorkerError>>()
        }};
    }

    match &column.logical_type {
        LogicalType::Boolean => values!(BooleanArray, ScalarValue::Boolean),
        LogicalType::Int64 => match array.data_type() {
            DataType::Int8 => values!(Int8Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int16 => values!(Int16Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int32 => values!(Int32Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int64 => values!(Int64Array, ScalarValue::Int64),
            DataType::UInt8 => values!(UInt8Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::UInt16 => {
                values!(UInt16Array, |value| ScalarValue::Int64(i64::from(value)))
            }
            DataType::UInt32 => {
                values!(UInt32Array, |value| ScalarValue::Int64(i64::from(value)))
            }
            _ => Err(unexpected_array(column)),
        },
        LogicalType::Double => match array.data_type() {
            DataType::Float32 => {
                values!(Float32Array, |value| ScalarValue::Double(f64::from(value)))
            }
            DataType::Float64 => values!(Float64Array, ScalarValue::Double),
            _ => Err(unexpected_array(column)),
        },
        LogicalType::Decimal { scale, .. } => values!(Decimal128Array, |value| {
            ScalarValue::Decimal {
                unscaled: value,
                scale: *scale,
            }
        }),
        LogicalType::String => {
            let typed = array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(|| unexpected_array(column))?;
            Ok((0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        None
                    } else {
                        Some(ScalarValue::String(typed.value(row).to_string()))
                    }
                })
                .collect())
        }
        LogicalType::Binary => {
            let typed = array
                .as_any()
                .downcast_ref::<BinaryArray>()
                .ok_or_else(|| unexpected_array(column))?;
            Ok((0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        None
                    } else {
                        Some(ScalarValue::Binary(typed.value(row).to_vec()))
                    }
                })
                .collect())
        }
        LogicalType::Date => values!(Date32Array, ScalarValue::Date),
        LogicalType::TimestampWithTimezone => {
            values!(
                TimestampMicrosecondArray,
                ScalarValue::TimestampWithTimezone
            )
        }
        LogicalType::TimestampWithoutTimezone => {
            values!(
                TimestampMicrosecondArray,
                ScalarValue::TimestampWithoutTimezone
            )
        }
    }
}

fn unexpected_array(column: &ColumnSchema) -> WorkerError {
    failure(
        ErrorCode::UnsupportedType,
        format!("unexpected Arrow representation for `{}`", column.name),
    )
}

fn sql_string(path: &Path) -> Result<String, WorkerError> {
    path.to_str()
        .map(|path| path.replace('\'', "''"))
        .ok_or_else(|| failure(ErrorCode::InvalidRequest, "input path is not valid UTF-8"))
}

unsafe fn c_string(pointer: *const std::os::raw::c_char) -> String {
    if pointer.is_null() {
        return String::from("DuckDB rejected the SQL statement");
    }
    // SAFETY: DuckDB returns a null-terminated string owned by its statement or
    // result; the caller copies it before destroying that owner.
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}

fn batch_failure(error: BatchError) -> WorkerError {
    failure(error.code(), error.message())
}

fn query_failure(context: &str, error: duckdb::Error) -> WorkerError {
    failure(ErrorCode::InvalidRequest, format!("{context}: {error}"))
}

fn io_failure(context: &str, error: std::io::Error) -> WorkerError {
    failure(ErrorCode::Internal, format!("{context}: {error}"))
}

fn failure(code: ErrorCode, message: impl Into<String>) -> WorkerError {
    WorkerError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_batch::{read_schema, read_table};
    use tempfile::TempDir;

    fn column(name: &str, logical_type: LogicalType) -> ColumnSchema {
        ColumnSchema {
            name: name.to_string(),
            logical_type,
            nullable: true,
        }
    }

    fn write_parquet(path: &Path, columns: &[ColumnSchema], rows: Vec<Row>) {
        let batch = record_batch(columns, &rows).expect("batch");
        let mut sink = BatchSink::create(path, columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");
    }

    fn input(alias: &str, path: &Path) -> WorkerQueryInput {
        WorkerQueryInput {
            alias: alias.to_string(),
            path: path.display().to_string(),
        }
    }

    fn request(
        directory: &Path,
        sql: &str,
        inputs: Vec<WorkerQueryInput>,
        max_rows: u64,
    ) -> WorkerQueryRequest {
        WorkerQueryRequest {
            sql: sql.to_string(),
            inputs,
            result_path: directory.join("result.parquet").display().to_string(),
            max_rows,
        }
    }

    fn assert_row(actual: &Row, expected: Row) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected.iter()) {
            match (actual, expected) {
                (None, None) => {}
                (Some(actual), Some(expected)) => assert!(actual.value_eq(expected)),
                _ => panic!("row value mismatch: {actual:?} != {expected:?}"),
            }
        }
    }

    fn assert_no_staging(directory: &Path) {
        let leftovers = fs::read_dir(directory)
            .expect("read directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with(".ledger-query-") && name.ends_with(".staging"))
            .collect::<Vec<_>>();
        assert!(
            leftovers.is_empty(),
            "staging directories remain: {leftovers:?}"
        );
    }

    #[test]
    fn with_join_aggregation_and_ordering_write_canonical_parquet() {
        let directory = TempDir::new().expect("temp");
        let sales = directory.path().join("sales.parquet");
        let targets = directory.path().join("targets.parquet");
        let ids = column("id", LogicalType::Int64);
        write_parquet(
            &sales,
            &[ids.clone(), column("name", LogicalType::String)],
            vec![
                vec![
                    Some(ScalarValue::Int64(1)),
                    Some(ScalarValue::String("one".into())),
                ],
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String("two".into())),
                ],
            ],
        );
        write_parquet(
            &targets,
            &[ids, column("amount", LogicalType::Int64)],
            vec![
                vec![Some(ScalarValue::Int64(2)), Some(ScalarValue::Int64(20))],
                vec![Some(ScalarValue::Int64(1)), Some(ScalarValue::Int64(10))],
            ],
        );

        let response = run(request(
            directory.path(),
            "WITH joined AS (\
               SELECT sales.id, sales.name, targets.amount \
               FROM sales JOIN targets ON sales.id = targets.id\
             ), totals AS (\
               SELECT id, max(name) AS name, cast(sum(amount) AS BIGINT) AS total \
               FROM joined GROUP BY id\
             ) SELECT id, name, total FROM totals ORDER BY id DESC",
            vec![input("sales", &sales), input("targets", &targets)],
            10,
        ))
        .expect("query");

        assert_eq!(response.row_count, 2);
        assert_eq!(
            response.bytes,
            fs::metadata(directory.path().join("result.parquet"))
                .expect("metadata")
                .len()
        );
        assert_eq!(response.result_hash.len(), 64);
        let (columns, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
        assert_eq!(
            columns
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>(),
            vec!["id", "name", "total"]
        );
        assert_row(
            &rows[0],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String("two".into())),
                Some(ScalarValue::Int64(20)),
            ],
        );
        assert_row(&rows[1][..1].to_vec(), vec![Some(ScalarValue::Int64(1))]);
        assert_no_staging(directory.path());
    }

    #[test]
    fn csv_inputs_are_normalized_and_paths_are_safely_quoted() {
        let directory = TempDir::new().expect("temp");
        let nested = directory.path().join("quoted'path");
        fs::create_dir(&nested).expect("nested");
        let csv = nested.join("sales.csv");
        fs::write(&csv, "id,amount\n1,10\n2,20\n").expect("csv");

        let response = run(request(
            directory.path(),
            "SELECT id, amount FROM sales ORDER BY id DESC",
            vec![input("sales", &csv)],
            10,
        ))
        .expect("query");
        assert_eq!(response.row_count, 2);
        let (_, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
        assert_row(
            &rows[0],
            vec![
                Some(ScalarValue::String("2".into())),
                Some(ScalarValue::String("20".into())),
            ],
        );
        assert_no_staging(directory.path());
    }

    #[test]
    fn empty_results_preserve_the_result_schema() {
        let directory = TempDir::new().expect("temp");
        let response = run(request(
            directory.path(),
            "SELECT 1 AS id, 'unused' AS name WHERE false",
            Vec::new(),
            10,
        ))
        .expect("query");
        assert_eq!(response.row_count, 0);
        assert_eq!(response.schema.len(), 2);
        let path = directory.path().join("result.parquet");
        assert_eq!(read_schema(&path).expect("schema"), response.schema);
        let (_, rows) = read_table(&path).expect("result");
        assert!(rows.is_empty());
    }

    #[test]
    fn scalar_results_convert_to_canonical_values() {
        let directory = TempDir::new().expect("temp");
        run(request(
            directory.path(),
            r#"SELECT
                true AS enabled,
                cast(42 AS BIGINT) AS id,
                cast(7 AS UINTEGER) AS unsigned_id,
                cast(0.5 AS FLOAT) AS ratio,
                cast(1.25 AS DOUBLE) AS amount,
                cast('12.34' AS DECIMAL(10, 2)) AS decimal_value,
                'hello' AS text,
                '\x00\x01'::BLOB AS binary_value,
                DATE '1970-01-02' AS date_value,
                TIMESTAMP '1970-01-01 00:00:01.000001' AS timestamp_value,
                TIMESTAMPTZ '1970-01-01 00:00:01.000001+00' AS timestamp_tz,
                NULL::VARCHAR AS missing"#,
            Vec::new(),
            10,
        ))
        .expect("query");
        let (columns, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
        assert_eq!(
            columns[5].logical_type,
            LogicalType::Decimal {
                precision: 10,
                scale: 2
            }
        );
        assert_eq!(rows.len(), 1);
        assert_row(
            &rows[0],
            vec![
                Some(ScalarValue::Boolean(true)),
                Some(ScalarValue::Int64(42)),
                Some(ScalarValue::Int64(7)),
                Some(ScalarValue::Double(0.5)),
                Some(ScalarValue::Double(1.25)),
                Some(ScalarValue::Decimal {
                    unscaled: 1234,
                    scale: 2,
                }),
                Some(ScalarValue::String("hello".into())),
                Some(ScalarValue::Binary(vec![0, 1])),
                Some(ScalarValue::Date(1)),
                Some(ScalarValue::TimestampWithoutTimezone(1_000_001)),
                Some(ScalarValue::TimestampWithTimezone(1_000_001)),
                None,
            ],
        );
    }

    #[test]
    fn invalid_and_case_insensitive_duplicate_aliases_are_rejected() {
        for alias in ["", "1sales", "sales-data", "销售"] {
            let directory = TempDir::new().expect("temp");
            let csv = directory.path().join("input.csv");
            fs::write(&csv, "id\n1\n").expect("csv");
            let error = run(request(
                directory.path(),
                "SELECT 1",
                vec![input(alias, &csv)],
                10,
            ))
            .expect_err("invalid alias");
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            assert!(!directory.path().join("result.parquet").exists());
        }

        let directory = TempDir::new().expect("temp");
        let csv = directory.path().join("input.csv");
        fs::write(&csv, "id\n1\n").expect("csv");
        let error = run(request(
            directory.path(),
            "SELECT 1",
            vec![input("Sales", &csv), input("sales", &csv)],
            10,
        ))
        .expect_err("duplicate alias");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn relative_paths_and_existing_results_are_rejected_without_overwrites() {
        let directory = TempDir::new().expect("temp");
        let error = run(WorkerQueryRequest {
            sql: "SELECT 1".into(),
            inputs: vec![WorkerQueryInput {
                alias: "input".into(),
                path: "input.csv".into(),
            }],
            result_path: directory
                .path()
                .join("result.parquet")
                .display()
                .to_string(),
            max_rows: 10,
        })
        .expect_err("relative input");
        assert_eq!(error.code, ErrorCode::InvalidRequest);

        let result = directory.path().join("result.parquet");
        fs::write(&result, b"keep").expect("existing");
        let error = run(request(directory.path(), "SELECT 1", Vec::new(), 10))
            .expect_err("existing result");
        assert_eq!(error.code, ErrorCode::WriteConflict);
        assert_eq!(fs::read(result).expect("existing contents"), b"keep");
    }

    #[test]
    fn forbidden_statement_families_are_rejected_before_execution() {
        for sql in [
            "SELECT 1; SELECT 2",
            "CREATE TABLE output AS SELECT 1",
            "INSERT INTO missing VALUES (1)",
            "COPY (SELECT 1) TO '/tmp/ledger-query-forbidden.parquet'",
            "ATTACH ':memory:' AS other",
            "PRAGMA version",
            "-- leading comment\n PRAGMA version",
            "/* outer /* nested */ comment */ PRAGMA version",
            "INSTALL parquet",
            "LOAD parquet",
            "CALL pragma_version()",
            "EXPLAIN SELECT 1",
        ] {
            let directory = TempDir::new().expect("temp");
            let error = run(request(directory.path(), sql, Vec::new(), 10)).expect_err(sql);
            assert_eq!(
                error.code,
                ErrorCode::InvalidRequest,
                "SQL: {sql}; error: {error:?}"
            );
            assert!(
                !directory.path().join("result.parquet").exists(),
                "SQL: {sql}"
            );
            assert_no_staging(directory.path());
        }
    }

    #[test]
    fn undeclared_parquet_paths_cannot_be_read() {
        let directory = TempDir::new().expect("temp");
        let secret = directory.path().join("undeclared.parquet");
        write_parquet(
            &secret,
            &[column("secret", LogicalType::String)],
            vec![vec![Some(ScalarValue::String("hidden".into()))]],
        );
        let sql = format!("SELECT * FROM read_parquet('{}')", secret.display());
        let error =
            run(request(directory.path(), &sql, Vec::new(), 10)).expect_err("undeclared input");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(!directory.path().join("result.parquet").exists());
    }

    #[test]
    fn row_limits_detect_overflow_and_remove_partial_results() {
        let exact = TempDir::new().expect("temp");
        let response = run(request(
            exact.path(),
            "SELECT i FROM range(4) AS rows(i)",
            Vec::new(),
            4,
        ))
        .expect("exact limit");
        assert_eq!(response.row_count, 4);

        let overflow = TempDir::new().expect("temp");
        let error = run(request(
            overflow.path(),
            "SELECT i FROM range(5) AS rows(i)",
            Vec::new(),
            4,
        ))
        .expect_err("overflow");
        assert_eq!(error.code, ErrorCode::TooLarge);
        assert!(!overflow.path().join("result.parquet").exists());
        assert_no_staging(overflow.path());
    }

    #[test]
    fn limits_are_clamped_to_the_hard_maximum() {
        let directory = TempDir::new().expect("temp");
        let error = run(request(
            directory.path(),
            "SELECT i FROM range(50001) AS rows(i)",
            Vec::new(),
            HARD_MAX_ROWS + 1,
        ))
        .expect_err("hard limit");
        assert_eq!(error.code, ErrorCode::TooLarge);
        assert!(!directory.path().join("result.parquet").exists());
    }

    #[test]
    fn unsupported_result_types_leave_no_output() {
        let directory = TempDir::new().expect("temp");
        let error = run(request(
            directory.path(),
            "SELECT [1, 2] AS nested",
            Vec::new(),
            10,
        ))
        .expect_err("unsupported");
        assert_eq!(error.code, ErrorCode::UnsupportedType);
        assert!(!directory.path().join("result.parquet").exists());
        assert_no_staging(directory.path());
    }
}
