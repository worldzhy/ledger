//! SQLite connector (ADR-011, ADR-015).
//!
//! Tables are catalogued from `sqlite_master` and read as full snapshots.
//! SQLite has no static column types, so only declarations with an unambiguous
//! affinity are catalogued: integer, real, text, blob and boolean. Numeric,
//! date/time and untyped columns are skipped together with their table instead
//! of being coerced lossily.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use futures_util::TryStreamExt;
use ledger_batch::{read_table, record_batch, BatchSink, Row};
use ledger_connector_protocol::{ConnectorError, ErrorCode, WriteBackMode};
use ledger_core::{
    sha256_hex, BatchStrategy, Catalog, ColumnSchema, Connection, ConnectionKind, LogicalType,
    Resource, ResourceKind, ScalarValue, WriteBackPlan, WriteMode,
};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteRow};
use sqlx::{Column, Connection as SqlConnection, Executor, Row as SqlRow, TypeInfo, ValueRef};

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ReadOutcome, ResolvedAuth, RowStream, WriteBackOutcome, WriteBackRequest,
};

/// A connection attempt should fail visibly, not stall the host.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// SQLite table connector.
pub struct Sqlite;

#[async_trait]
impl Connector for Sqlite {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        let mut database = connect(connection, auth).await?;
        let tables = sqlx::query(TABLES_SQL)
            .fetch_all(&mut database)
            .await
            .map_err(db_error)?;

        let mut resources = Vec::with_capacity(tables.len());
        for row in tables {
            let table: String = get(&row, "name")?.unwrap_or_default();
            if table.is_empty() {
                continue;
            }
            let columns = columns_of(&mut database, &table).await?;
            let Some(columns) = columns else {
                continue;
            };
            if columns.is_empty() {
                continue;
            }
            resources.push(Resource {
                resource: table.clone(),
                kind: ResourceKind::Table,
                write_mode: WriteMode::Replace,
                schema: Some(columns),
                primary_key: primary_key_of(&mut database, &table).await?,
            });
        }

        let fingerprint = sha256_hex(&serde_json::to_vec(&resources).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("catalog encoding failed: {error}"),
            )
        })?);
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources,
            discovered_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            fingerprint,
        })
    }

    async fn read(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ReadOutcome, ConnectorError> {
        let mut database = connect(request.connection, auth).await?;
        if request.schema.is_empty() {
            return Err(invalid("extraction requires a non-empty schema"));
        }
        let projection = request
            .schema
            .iter()
            .map(|column| quote(&column.name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!("SELECT {projection} FROM {}", quote(request.resource));

        let mut rows = sqlx::query(&sql).fetch(&mut database);
        let schema = request.schema;
        let mut stream = RowStream::new();
        while let Some(row) = rows.try_next().await.map_err(db_error)? {
            let mut values = Vec::with_capacity(schema.len());
            for (index, column) in schema.iter().enumerate() {
                values.push(decode(&row, index, &column.logical_type)?);
            }
            stream.push(values, |rows| {
                let batch = record_batch(schema, rows).map_err(batch_failure)?;
                sink.write(&batch).map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
        }
        stream.finish(|rows| {
            let batch = record_batch(schema, rows).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })?;
        Ok(ReadOutcome::default())
    }

    async fn query(
        &self,
        request: &QueryRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        let mut database = connect(request.connection, auth).await?;
        let mut query = sqlx::query(request.sql);
        for param in &request.params {
            query = bind_param(query, param)?;
        }
        let mut rows = query.fetch(&mut database);
        let mut columns: Option<Vec<ColumnSchema>> = None;
        let mut stream: Option<RowStream> = None;
        let mut written = 0u64;
        let mut truncated = false;

        while let Some(row) = rows.try_next().await.map_err(db_error)? {
            if columns.is_none() {
                let declared = schema_of_row(&row)?;
                sink.begin(&declared).map_err(batch_failure)?;
                stream = Some(RowStream::new());
                columns = Some(declared);
            }
            if written >= request.max_rows {
                truncated = true;
                break;
            }
            let declared = columns.as_ref().expect("schema was just declared");
            let mut values = Vec::with_capacity(declared.len());
            for (index, column) in declared.iter().enumerate() {
                values.push(decode(&row, index, &column.logical_type)?);
            }
            written += 1;
            let declared_owned = declared.clone();
            stream
                .as_mut()
                .expect("stream follows schema declaration")
                .push(values, |rows| {
                    sink.write(&declared_owned, rows).map_err(batch_failure)?;
                    Ok(rows.len() as u64)
                })?;
        }
        drop(rows);

        let declared = match columns {
            Some(columns) => columns,
            None => {
                // No row arrived, so the column list comes from the prepared
                // statement instead.
                let described = database.describe(request.sql).await.map_err(db_error)?;
                let columns = schema_of_definition(described.columns())?;
                sink.begin(&columns).map_err(batch_failure)?;
                columns
            }
        };
        if let Some(stream) = stream {
            stream.finish(|rows| {
                sink.write(&declared, rows).map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
        }

        Ok(QueryOutcome { truncated })
    }

    async fn write_back(
        &self,
        request: &WriteBackRequest<'_>,
        auth: &ResolvedAuth,
    ) -> Result<WriteBackOutcome, ConnectorError> {
        // Write-back uses a writable connection — the read-only `connect()`
        // helper opens the database with `.read_only(true)`. The control plane
        // already gated the run-type stamp before dispatch; SQLite supports
        // writes, so a stamped pass opens a writable connection here.
        let mut database = connect_writable(request.connection, auth).await?;
        let (schema, rows) = read_processed_batch(request.batch_dir)?;

        if request.plan.match_keys.is_empty() {
            return Err(invalid("write-back plan requires at least one match key"));
        }
        if request.plan.column_map.is_empty() {
            return Err(invalid(
                "write-back plan requires at least one column mapping",
            ));
        }

        // Index the processed columns by name so the plan's source references
        // resolve unambiguously.
        let source_index: std::collections::HashMap<&str, usize> = schema
            .iter()
            .enumerate()
            .map(|(index, column)| (column.name.as_str(), index))
            .collect();
        for mapping in &request.plan.column_map {
            if !source_index.contains_key(mapping.source.as_str()) {
                return Err(invalid(format!(
                    "processed batch has no source column `{}`",
                    mapping.source
                )));
            }
        }
        for key in &request.plan.match_keys {
            if !source_index.contains_key(key.as_str()) {
                return Err(invalid(format!(
                    "processed batch has no match-key column `{key}`"
                )));
            }
        }

        match request.plan.strategy {
            BatchStrategy::UpdateListed => {
                write_back_update_listed(
                    &mut database,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &schema,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::UpdateAndDeleteNotListed => Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "updateAndDeleteNotListed is not yet implemented for sqlite",
            )),
            BatchStrategy::InsertListed => {
                write_back_insert_listed(
                    &mut database,
                    request.plan,
                    request.mode,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::InsertAndDeleteNotListed => Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "insertAndDeleteNotListed is not yet implemented for sqlite",
            )),
            BatchStrategy::UpsertListed => Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "upsertListed is not yet implemented for sqlite",
            )),
            BatchStrategy::UpsertAndDeleteNotListed => Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "upsertAndDeleteNotListed is not yet implemented for sqlite",
            )),
            BatchStrategy::DeleteListed | BatchStrategy::DeleteAll => Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "delete strategy is not yet implemented for sqlite",
            )),
        }
    }
}

/// Reads the processed Parquet batch the plan writes from.
///
/// The directory holds exactly one staging file (the control plane names it
/// when it freezes the run); we take the first `.parquet` entry.
fn read_processed_batch(batch_dir: &str) -> Result<(Vec<ColumnSchema>, Vec<Row>), ConnectorError> {
    let dir = std::path::Path::new(batch_dir);
    if !dir.is_dir() {
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            format!("batch directory `{batch_dir}` does not exist"),
        ));
    }
    let file = std::fs::read_dir(dir)
        .map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot read batch directory: {error}"),
            )
        })?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().ends_with(".parquet"))
        .ok_or_else(|| {
            ConnectorError::new(
                ErrorCode::InvalidRequest,
                format!("no parquet file in batch directory `{batch_dir}`"),
            )
        })?
        .path();
    read_table(&file).map_err(batch_failure)
}

/// Counts rows the plan would touch and, on dry-run of `Update`, captures the
/// before-image.
async fn count_and_snapshot(
    database: &mut SqliteConnection,
    plan: &ledger_core::WriteBackPlan,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<(u64, Option<String>), ConnectorError> {
    let key_columns: Vec<usize> = plan
        .match_keys
        .iter()
        .map(|key| source_index[key.as_str()])
        .collect();
    let quoted_keys = plan
        .match_keys
        .iter()
        .map(|key| quote(key))
        .collect::<Vec<_>>()
        .join(", ");
    let target = quote(&plan.target_table);

    // Build a single `SELECT COUNT(*)` with the match keys bound as a tuple
    // IN list. SQLite accepts `(a, b) IN ((?, ?), (?, ?))`.
    let placeholders = rows
        .iter()
        .map(|_| {
            format!(
                "({})",
                plan.match_keys
                    .iter()
                    .map(|_| "?")
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT COUNT(*) FROM {target} WHERE ({quoted_keys}) IN ({placeholders})");
    let mut query = sqlx::query(&sql);
    for row in rows {
        for &index in &key_columns {
            query = bind_scalar(query, &row[index])?;
        }
    }
    let count: i64 = query
        .fetch_one(&mut *database)
        .await
        .map_err(db_error)?
        .try_get(0)
        .map_err(db_error)?;

    let before_image_path = if let Some(dir) = snapshot_dir {
        // Snapshot the matching rows back to a Parquet file so a bad execute
        // can be undone.
        std::fs::create_dir_all(dir).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create snapshot directory: {error}"),
            )
        })?;
        let snapshot_sql =
            format!("SELECT * FROM {target} WHERE ({quoted_keys}) IN ({placeholders})");
        let mut snapshot_query = sqlx::query(&snapshot_sql);
        for row in rows {
            for &index in &key_columns {
                snapshot_query = bind_scalar(snapshot_query, &row[index])?;
            }
        }
        let mut db_rows = snapshot_query.fetch(&mut *database);
        use futures_util::TryStreamExt;
        let mut columns: Option<Vec<ColumnSchema>> = None;
        let mut stream: Option<RowStream> = None;
        let snapshot_path = std::path::Path::new(dir).join("before.parquet");
        let mut sink = BatchSink::create_with_max_rows(
            &snapshot_path,
            // Placeholder schema; overwritten on first row.
            &[ColumnSchema {
                name: String::from("placeholder"),
                logical_type: LogicalType::String,
                nullable: true,
            }],
            Some(10_000),
        )
        .map_err(batch_failure)?;
        while let Some(db_row) = db_rows.try_next().await.map_err(db_error)? {
            if columns.is_none() {
                let declared = schema_of_row(&db_row)?;
                // Replace the placeholder sink with the real schema.
                drop(sink);
                std::fs::remove_file(&snapshot_path).ok();
                sink = BatchSink::create_with_max_rows(&snapshot_path, &declared, Some(10_000))
                    .map_err(batch_failure)?;
                stream = Some(RowStream::new());
                columns = Some(declared);
            }
            let declared = columns.as_ref().expect("schema was just declared");
            let mut values = Vec::with_capacity(declared.len());
            for (index, column) in declared.iter().enumerate() {
                values.push(decode(&db_row, index, &column.logical_type)?);
            }
            let declared_owned = declared.clone();
            stream
                .as_mut()
                .expect("stream follows schema declaration")
                .push(values, |rows| {
                    let batch = record_batch(&declared_owned, rows).map_err(batch_failure)?;
                    sink.write(&batch).map_err(batch_failure)?;
                    Ok(rows.len() as u64)
                })?;
        }
        if let Some(stream) = stream {
            let declared = columns.as_ref().expect("schema declared");
            let declared_owned = declared.clone();
            stream.finish(|rows| {
                let batch = record_batch(&declared_owned, rows).map_err(batch_failure)?;
                sink.write(&batch).map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
        }
        let _ = sink.finish().map_err(batch_failure)?;
        Some(snapshot_path.to_string_lossy().to_string())
    } else {
        None
    };

    Ok((count.max(0) as u64, before_image_path))
}

/// `UpdateListed` semantics (ADR-019 semantics A).
async fn write_back_update_listed(
    database: &mut SqliteConnection,
    plan: &ledger_core::WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    _schema: &[ColumnSchema],
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let (affected, before_image_path) =
        count_and_snapshot(database, plan, snapshot_dir, rows, source_index).await?;

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path,
        });
    }

    // Execute: wrap the whole update in a transaction (small-batch rollback,
    // ADR-019 decision two).
    let mut tx = database.begin().await.map_err(db_error)?;
    let set_assignments = plan
        .column_map
        .iter()
        .map(|mapping| format!("{} = ?", quote(&mapping.target)))
        .collect::<Vec<_>>()
        .join(", ");
    let quoted_keys = plan
        .match_keys
        .iter()
        .map(|key| quote(key))
        .collect::<Vec<_>>()
        .join(", ");
    let target = quote(&plan.target_table);
    let sql = format!("UPDATE {target} SET {set_assignments} WHERE ({quoted_keys}) = (");
    // One set of match-key placeholders per row.
    let sql = format!(
        "{sql}{})",
        plan.match_keys
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut written = 0u64;
    for row in rows {
        let mut query = sqlx::query(&sql);
        // SET values first.
        for mapping in &plan.column_map {
            let index = source_index[mapping.source.as_str()];
            query = bind_scalar(query, &row[index])?;
        }
        // Then the match-key values in the WHERE clause.
        for key in &plan.match_keys {
            let index = source_index[key.as_str()];
            query = bind_scalar(query, &row[index])?;
        }
        let result = query.execute(&mut *tx).await.map_err(db_error)?;
        written += result.rows_affected();
    }
    tx.commit().await.map_err(db_error)?;

    Ok(WriteBackOutcome {
        affected_rows: affected,
        written_rows: written,
        before_image_path,
    })
}

/// `InsertListed` semantics (ADR-019 semantics B).
async fn write_back_insert_listed(
    database: &mut SqliteConnection,
    plan: &ledger_core::WriteBackPlan,
    mode: WriteBackMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    // For Insert the "affected" count is the number of rows we would append,
    // i.e. the batch size itself — there is nothing to pre-count on the target.
    let affected = rows.len() as u64;

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path: None,
        });
    }

    let target = quote(&plan.target_table);
    let targets = plan
        .column_map
        .iter()
        .map(|mapping| quote(&mapping.target))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (0..plan.column_map.len())
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("INSERT INTO {target} ({targets}) VALUES ({placeholders})");

    let mut tx = database.begin().await.map_err(db_error)?;
    let mut written = 0u64;
    for row in rows {
        let mut query = sqlx::query(&sql);
        for mapping in &plan.column_map {
            let index = source_index[mapping.source.as_str()];
            query = bind_scalar(query, &row[index])?;
        }
        let result = query.execute(&mut *tx).await.map_err(db_error)?;
        written += result.rows_affected();
    }
    tx.commit().await.map_err(db_error)?;

    Ok(WriteBackOutcome {
        affected_rows: affected,
        written_rows: written,
        before_image_path: None,
    })
}

/// Binds one optional scalar value to a prepared statement.
fn bind_scalar<'q>(
    query: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    value: &'q Option<ScalarValue>,
) -> Result<sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>, ConnectorError>
{
    Ok(match value {
        None => query.bind(Option::<String>::None),
        Some(ScalarValue::Boolean(value)) => query.bind(*value),
        Some(ScalarValue::Int64(value)) => query.bind(*value),
        Some(ScalarValue::Double(value)) => query.bind(*value),
        Some(ScalarValue::String(value)) => query.bind(value.clone()),
        Some(ScalarValue::Binary(value)) => query.bind(value.clone()),
        other => {
            return Err(invalid(format!(
                "cannot bind scalar `{other:?}` as a SQLite parameter"
            )))
        }
    })
}

/// Builds a writable connection — the counterpart of `connect()` for write-back.
async fn connect_writable(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<SqliteConnection, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if dsn.is_empty() {
        return Err(invalid("the connection has no database path"));
    }
    let options = SqliteConnectOptions::from_str(dsn)
        .map_err(|error| invalid(format!("invalid SQLite DSN: {error}")))?;
    let database = tokio::time::timeout(CONNECT_TIMEOUT, SqliteConnection::connect_with(&options))
        .await
        .map_err(|_| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                "the SQLite database did not open within the timeout",
            )
        })?
        .map_err(db_error)?;
    Ok(database)
}

/// Binds one JSON parameter positionally (`?` placeholders).
///
/// Scalars keep their native type; arrays and objects travel as JSON text and
/// null as text NULL.
fn bind_param<'q>(
    query: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    param: &'q Value,
) -> Result<sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>, ConnectorError>
{
    Ok(match param {
        Value::Null => query.bind(Option::<String>::None),
        Value::Bool(value) => query.bind(*value),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                query.bind(value)
            } else if let Some(value) = number.as_u64() {
                if value <= i64::MAX as u64 {
                    query.bind(value as i64)
                } else {
                    query.bind(value as f64)
                }
            } else {
                match number.as_f64() {
                    Some(value) => query.bind(value),
                    None => return Err(invalid("numeric parameter is not representable")),
                }
            }
        }
        Value::String(value) => query.bind(value.clone()),
        other => query.bind(sqlx::types::Json(other.clone())),
    })
}

/// Builds the read-only connection a request may use.
///
/// The database is opened with `.read_only(true)` (ADR-019 decision three), so
/// this path is safe for any connection.
async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<SqliteConnection, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if dsn.is_empty() {
        return Err(invalid("the connection has no database path"));
    }
    let options = SqliteConnectOptions::from_str(dsn)
        .map_err(|error| invalid(format!("invalid SQLite DSN: {error}")))?
        .read_only(true);
    let mut database =
        tokio::time::timeout(CONNECT_TIMEOUT, SqliteConnection::connect_with(&options))
            .await
            .map_err(|_| {
                ConnectorError::new(
                    ErrorCode::Unreachable,
                    "the SQLite database did not open within the timeout",
                )
            })?
            .map_err(db_error)?;
    sqlx::query("PRAGMA query_only = ON")
        .execute(&mut database)
        .await
        .map_err(db_error)?;
    Ok(database)
}

/// Reads the declared columns of one table, or `None` when any column has no
/// unambiguous affinity.
async fn columns_of(
    database: &mut SqliteConnection,
    table: &str,
) -> Result<Option<Vec<ColumnSchema>>, ConnectorError> {
    let pragma = format!("PRAGMA table_info({})", quote(table));
    let rows = sqlx::query(&pragma)
        .fetch_all(&mut *database)
        .await
        .map_err(db_error)?;
    let mut columns = Vec::with_capacity(rows.len());
    for row in rows {
        let name: String = get(&row, "name")?.unwrap_or_default();
        let declared: String = get(&row, "type")?.unwrap_or_default();
        let not_null: i64 = get(&row, "notnull")?.unwrap_or(0);
        let Some(logical_type) = column_type(&declared) else {
            return Ok(None);
        };
        if name.is_empty() {
            return Ok(None);
        }
        columns.push(ColumnSchema {
            name,
            logical_type,
            nullable: not_null == 0,
        });
    }
    Ok(Some(columns))
}

async fn primary_key_of(
    database: &mut SqliteConnection,
    table: &str,
) -> Result<Vec<String>, ConnectorError> {
    let pragma = format!("PRAGMA table_info({})", quote(table));
    let rows = sqlx::query(&pragma)
        .fetch_all(&mut *database)
        .await
        .map_err(db_error)?;
    let mut keyed = Vec::new();
    for row in rows {
        let position: i64 = get(&row, "pk")?.unwrap_or(0);
        if position > 0 {
            let name: String = get(&row, "name")?.unwrap_or_default();
            keyed.push((position, name));
        }
    }
    keyed.sort_by_key(|(position, _)| *position);
    Ok(keyed.into_iter().map(|(_, name)| name).collect())
}

/// Maps a declared SQLite type to a canonical logical type.
///
/// Only explicit affinities are accepted. `NUMERIC`/`DECIMAL`, date/time and
/// empty declarations stay unsupported so extraction never silently loses
/// precision or meaning.
fn column_type(declared: &str) -> Option<LogicalType> {
    let base = declared
        .split('(')
        .next()
        .unwrap_or(declared)
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    if base.contains("bool") {
        Some(LogicalType::Boolean)
    } else if base.contains("int") {
        Some(LogicalType::Int64)
    } else if base.contains("char") || base.contains("clob") || base.contains("text") {
        Some(LogicalType::String)
    } else if base.contains("blob") {
        Some(LogicalType::Binary)
    } else if base.contains("real") || base.contains("floa") || base.contains("doub") {
        Some(LogicalType::Double)
    } else {
        None
    }
}

fn schema_of_row(row: &SqliteRow) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut columns = Vec::with_capacity(row.columns().len());
    for (index, column) in row.columns().iter().enumerate() {
        let declared = column.type_info().name();
        // Prefer the declared type so a boolean or text column keeps its
        // canonical type; expressions only expose the runtime type.
        let source = if declared == "NULL" {
            row.try_get_raw(index)
                .map(|value| value.type_info().name().to_string())
                .unwrap_or_else(|_| String::from("NULL"))
        } else {
            declared.to_string()
        };
        let Some(logical_type) = column_type(&source) else {
            return Err(unsupported_column(column.name(), &source));
        };
        columns.push(ColumnSchema {
            name: column.name().to_string(),
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

/// Builds the query result schema from the column metadata of an empty result.
fn schema_of_definition(
    definitions: &[sqlx::sqlite::SqliteColumn],
) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut columns = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let declared = definition.type_info().name();
        let Some(logical_type) = column_type(declared) else {
            return Err(unsupported_column(definition.name(), declared));
        };
        columns.push(ColumnSchema {
            name: definition.name().to_string(),
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

fn unsupported_column(name: &str, declared: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::UnsupportedType,
        format!("query column `{name}` has unsupported type `{declared}`"),
    )
}

/// Reads one cell and normalizes it to the expected logical type.
fn decode(
    row: &SqliteRow,
    index: usize,
    expected: &LogicalType,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let column = &row.columns()[index];
    let mismatch = || {
        let actual = row
            .try_get_raw(index)
            .map(|value| value.type_info().name().to_string())
            .unwrap_or_else(|_| String::from("unknown"));
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` has type `{actual}`, expected {}",
                column.name(),
                label(expected)
            ),
        )
    };
    match expected {
        LogicalType::Boolean => match get_at::<bool>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Boolean)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Int64 => match get_at::<i64>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Int64)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Double => match get_at::<f64>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Double)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::String => match get_at::<String>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::String)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Binary => match get_at::<Vec<u8>>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Binary)),
            Err(_) => Err(mismatch()),
        },
        other => Err(ConnectorError::new(
            ErrorCode::UnsupportedType,
            format!(
                "column `{}` cannot be decoded as {} from SQLite",
                column.name(),
                label(other)
            ),
        )),
    }
}

fn get<T>(row: &SqliteRow, column: &str) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get::<Option<T>, _>(column).map_err(db_error)
}

fn get_at<T>(row: &SqliteRow, index: usize) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get::<Option<T>, _>(index).map_err(db_error)
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn label(logical: &LogicalType) -> &'static str {
    match logical {
        LogicalType::Boolean => "boolean",
        LogicalType::Int64 => "int64",
        LogicalType::Double => "double",
        LogicalType::Decimal { .. } => "decimal",
        LogicalType::String => "string",
        LogicalType::Binary => "binary",
        LogicalType::Date => "date",
        LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

/// Maps driver failures onto the shared vocabulary.
fn db_error(error: sqlx::Error) -> ConnectorError {
    let code = match &error {
        sqlx::Error::Database(database) => match database.code().as_deref() {
            // SQLITE_READONLY
            Some("8") => ErrorCode::Unauthorized,
            // SQLITE_CONSTRAINT
            Some("19") => ErrorCode::InvalidRequest,
            // SQLITE_BUSY, SQLITE_LOCKED, SQLITE_CANTOPEN
            Some("5") | Some("6") | Some("14") => ErrorCode::Unreachable,
            _ => ErrorCode::Internal,
        },
        sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::PoolTimedOut => {
            ErrorCode::Unreachable
        }
        sqlx::Error::Configuration(_) => ErrorCode::InvalidRequest,
        _ => ErrorCode::Internal,
    };
    ConnectorError::new(code, error.to_string())
}

const TABLES_SQL: &str = "
    SELECT name
      FROM sqlite_master
     WHERE type = 'table'
       AND name NOT LIKE 'sqlite_%'
     ORDER BY name";

#[cfg(test)]
mod tests {
    use super::column_type;
    use ledger_core::LogicalType;

    #[test]
    fn maps_explicit_affinities() {
        assert_eq!(column_type("INTEGER"), Some(LogicalType::Int64));
        assert_eq!(column_type("BIGINT"), Some(LogicalType::Int64));
        assert_eq!(column_type("VARCHAR(20)"), Some(LogicalType::String));
        assert_eq!(column_type("TEXT"), Some(LogicalType::String));
        assert_eq!(column_type("BLOB"), Some(LogicalType::Binary));
        assert_eq!(column_type("REAL"), Some(LogicalType::Double));
        assert_eq!(column_type("DOUBLE PRECISION"), Some(LogicalType::Double));
        assert_eq!(column_type("BOOLEAN"), Some(LogicalType::Boolean));
    }

    #[test]
    fn leaves_ambiguous_declarations_unsupported() {
        assert_eq!(column_type(""), None);
        assert_eq!(column_type("NUMERIC"), None);
        assert_eq!(column_type("DECIMAL(10, 2)"), None);
        assert_eq!(column_type("DATE"), None);
        assert_eq!(column_type("DATETIME"), None);
        assert_eq!(column_type("JSON"), None);
    }
}
