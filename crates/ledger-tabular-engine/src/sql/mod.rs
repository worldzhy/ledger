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

use duckdb::{ffi, Connection};
use ledger_error_codes::ErrorCode;
use ledger_parquet_io::{record_batch, ParquetIoError, BatchSink};
use ledger_types::{ColumnSchema, LogicalType};

use ledger_tabular_protocol::{
    WorkerError, WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse,
};

use crate::convert::{canonical_type, convert_batch};
use crate::failure;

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
    let table = ledger_file_reader::read_strict(source).map_err(batch_failure)?;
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

    fn configure_executor(&self, allowed: &str) -> Result<(), WorkerError> {
        self.execute_control("SET GLOBAL autoinstall_known_extensions = false")?;
        self.execute_control("SET GLOBAL autoload_known_extensions = false")?;
        self.execute_control(&format!("SET GLOBAL allowed_paths = [{allowed}]"))?;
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
        self.validate_statement(sql, validate_prepared)
    }

    fn validate_executor(&self, sql: &str) -> Result<(), WorkerError> {
        self.validate_statement(sql, validate_executor_prepared)
    }

    fn validate_statement<T>(
        &self,
        sql: &str,
        validate: unsafe fn(ffi::duckdb_prepared_statement) -> Result<T, WorkerError>,
    ) -> Result<T, WorkerError> {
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

            let result = validate(prepared);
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

unsafe fn validate_executor_prepared(
    prepared: ffi::duckdb_prepared_statement,
) -> Result<(), WorkerError> {
    // SAFETY: the caller owns a successfully prepared statement until this
    // function returns.
    unsafe {
        let statement_type = ffi::duckdb_prepared_statement_type(prepared);
        if !matches!(
            statement_type,
            ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_SELECT
                | ffi::duckdb_statement_type_DUCKDB_STATEMENT_TYPE_COPY
        ) {
            return Err(failure(
                ErrorCode::InvalidRequest,
                "only a single SELECT or COPY ... TO statement is allowed",
            ));
        }
        if ffi::duckdb_nparams(prepared) != 0 {
            return Err(failure(
                ErrorCode::InvalidRequest,
                "SQL parameters are not supported for executor queries",
            ));
        }
        Ok(())
    }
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

fn batch_failure(error: ParquetIoError) -> WorkerError {
    failure(error.code(), error.message())
}

fn query_failure(context: &str, error: duckdb::Error) -> WorkerError {
    failure(ErrorCode::InvalidRequest, format!("{context}: {error}"))
}

/// Executor-facing SQL runner — permits a single SELECT or
/// `COPY ... TO ... (FORMAT PARQUET)` statement.
///
/// Used by the DAG executor's [`ledger_types::TransformSpec::Sql`] path: the
/// agent generates one DuckDB SQL statement that reads upstream parquet
/// datasets via `read_parquet('/path/to/upstream.parquet')` and writes its
/// output with `COPY (...) TO '/path/to/output.parquet' (FORMAT PARQUET)`.
///
/// `input_paths` are the files DuckDB must be allowed to read (their
/// directories are added to the allow-list too); `output_path` is the parquet
/// file this SQL produces (its parent directory is added as well).
///
/// The returned path is the absolute path the SQL wrote to (same as
/// `output_path`), so the caller can bind it to the transform node's
/// [`OutputPort`].
pub fn run_executor_sql(
    sql: &str,
    input_paths: &[&Path],
    output_path: &Path,
) -> Result<(), WorkerError> {
    if sql.trim().is_empty() {
        return Err(failure(ErrorCode::InvalidRequest, "SQL must not be empty"));
    }

    // Compute allowed_paths: every input file, each input's directory, plus
    // the output directory. DuckDB's `allowed_paths` matches its entries
    // literally — a bare directory does not grant access to the files inside
    // it — so the input files themselves must be listed.
    let mut allowed_entries: Vec<PathBuf> = Vec::new();
    for path in input_paths {
        allowed_entries.push(path.to_path_buf());
        if let Some(parent) = path.parent() {
            allowed_entries.push(parent.to_path_buf());
        }
    }
    if let Some(parent) = output_path.parent() {
        allowed_entries.push(parent.to_path_buf());
    }
    allowed_entries.push(output_path.to_path_buf());

    let allowed = allowed_entries
        .iter()
        .map(|p| {
            let s = p.to_string_lossy().into_owned();
            // escape single quotes for DuckDB SQL string literal
            let escaped = s.replace('\'', "''");
            format!("'{escaped}'")
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut raw = RawDatabase::open()?;
    raw.configure_executor(&allowed)?;
    raw.validate_executor(sql)?;
    raw.disconnect();

    // SAFETY: `raw` owns a live in-memory database and keeps it alive until
    // after this new connection has been dropped.
    let connection = unsafe { Connection::open_from_raw(raw.database) }
        .map_err(|e| query_failure("failed to reopen DuckDB", e))?;

    // Execute only after DuckDB has validated the statement boundary and type.
    connection
        .execute(sql, [])
        .map_err(|e| query_failure("executor SQL failed", e))?;

    Ok(())
}

fn io_failure(context: &str, error: std::io::Error) -> WorkerError {
    failure(ErrorCode::Internal, format!("{context}: {error}"))
}

#[cfg(test)]
mod tests;
