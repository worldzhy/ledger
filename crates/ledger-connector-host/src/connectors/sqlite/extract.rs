//! Catalog discovery and row extraction for SQLite tables.
//!
//! Tables are catalogued from `sqlite_master`; a table is skipped when any
//! declared column has no unambiguous affinity (see [`super::encode::column_type`]).

use chrono::{SecondsFormat, Utc};
use futures_util::TryStreamExt;
use sqlx::sqlite::SqliteConnection;

use ledger_batch::{record_batch, BatchSink};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, Resource, ResourceKind, RunKind, WriteMode,
};

use crate::connector::{batch_failure, ExtractOutcome, ExtractionRequest, ResolvedAuth, RowStream};

use super::connect::connect;
use super::encode::{column_type, db_error, decode, get, invalid, quote};

/// `sqlite_master` filter: list user tables only, in declaration order.
const TABLES_SQL: &str = "
    SELECT name
      FROM sqlite_master
     WHERE type = 'table'
       AND name NOT LIKE 'sqlite_%'
     ORDER BY name";

/// Discovers user tables with an unambiguous affinity and returns their catalog.
pub(crate) async fn discover(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<Catalog, ConnectorError> {
    let mut database = connect(connection, auth, RunKind::Analysis).await?;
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

/// Extracts a full snapshot of one table into the sink.
pub(crate) async fn extract(
    request: &ExtractionRequest<'_>,
    auth: &ResolvedAuth,
    sink: &mut BatchSink,
) -> Result<ExtractOutcome, ConnectorError> {
    let mut database = connect(request.connection, auth, RunKind::Analysis).await?;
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
    Ok(ExtractOutcome::default())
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

/// Reads the primary key columns of one table, ordered by position.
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
