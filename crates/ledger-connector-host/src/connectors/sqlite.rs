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
use ledger_batch::{record_batch, BatchSink, Row};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, ConnectionKind, LogicalType, Resource,
    ResourceKind, ScalarValue, WriteMode,
};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteRow};
use sqlx::{Column, Connection as SqlConnection, Executor, Row as SqlRow, TypeInfo, ValueRef};

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ReadOutcome, ResolvedAuth,
};

/// Rows buffered between the database and one Parquet write.
const WRITE_BATCH: usize = 1_000;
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
        let mut buffer: Vec<Row> = Vec::with_capacity(WRITE_BATCH);
        while let Some(row) = rows.try_next().await.map_err(db_error)? {
            let mut values = Vec::with_capacity(request.schema.len());
            for (index, column) in request.schema.iter().enumerate() {
                values.push(decode(&row, index, &column.logical_type)?);
            }
            buffer.push(values);
            if buffer.len() == WRITE_BATCH {
                let batch = record_batch(request.schema, &buffer).map_err(batch_failure)?;
                sink.write(&batch).map_err(batch_failure)?;
                buffer.clear();
            }
        }
        if !buffer.is_empty() {
            let batch = record_batch(request.schema, &buffer).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
        }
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
        let mut buffer: Vec<Row> = Vec::with_capacity(WRITE_BATCH);
        let mut written = 0u64;
        let mut truncated = false;

        while let Some(row) = rows.try_next().await.map_err(db_error)? {
            if columns.is_none() {
                let declared = schema_of_row(&row)?;
                sink.begin(&declared).map_err(batch_failure)?;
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
            buffer.push(values);
            if buffer.len() == WRITE_BATCH {
                sink.write(declared, &buffer).map_err(batch_failure)?;
                buffer.clear();
            }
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
        if !buffer.is_empty() {
            sink.write(&declared, &buffer).map_err(batch_failure)?;
        }

        Ok(QueryOutcome { truncated })
    }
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
async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<SqliteConnection, ConnectorError> {
    if !connection.read_only {
        return Err(invalid("only read-only connections are supported"));
    }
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
