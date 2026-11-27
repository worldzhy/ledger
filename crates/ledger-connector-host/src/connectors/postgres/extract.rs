//! Read-only PostgreSQL paths: catalog discovery and full-table extraction.
//!
//! Both go through the shared [`connect`] builder, so they always run under
//! `default_transaction_read_only`.

use std::collections::{BTreeMap, HashSet};

use chrono::{SecondsFormat, Utc};
use futures_util::TryStreamExt;
use ledger_batch::{record_batch, BatchSink};
use ledger_connector_protocol::ConnectorError;
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, Resource, ResourceKind, RunKind, WriteMode,
};
use sqlx::postgres::PgConnection;

use crate::connector::{batch_failure, ExtractOutcome, ExtractionRequest, ResolvedAuth, RowStream};

use super::connect::connect;
use super::encode::{column_type, db_error, decode, get, invalid, quote, split_resource};

const COLUMNS_SQL: &str = "
    SELECT n.nspname AS schema_name,
           c.relname AS table_name,
           a.attname AS column_name,
           t.typname AS type_name,
           a.atttypmod AS type_modifier,
           NOT a.attnotnull AS nullable
      FROM pg_catalog.pg_class c
      JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
      JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
      JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
     WHERE c.relkind IN ('r', 'p')
       AND a.attnum > 0
       AND NOT a.attisdropped
       AND n.nspname NOT IN ('pg_catalog', 'information_schema')
       AND n.nspname NOT LIKE 'pg_temp%'
       AND n.nspname NOT LIKE 'pg_toast%'
     ORDER BY n.nspname, c.relname, a.attnum";

const PRIMARY_KEY_SQL: &str = "
    SELECT a.attname
      FROM pg_catalog.pg_index i
      JOIN pg_catalog.pg_class c ON c.oid = i.indrelid
      JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
      JOIN pg_catalog.pg_attribute a
        ON a.attrelid = c.oid AND a.attnum = ANY (i.indkey)
     WHERE n.nspname = $1 AND c.relname = $2 AND i.indisprimary
     ORDER BY array_position(i.indkey, a.attnum)";

/// Catalogs every table in the connection, keeping only those whose columns
/// all fall inside the ADR-015 logical type set.
pub(crate) async fn discover(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<Catalog, ConnectorError> {
    let mut database = connect(connection, auth, RunKind::Analysis).await?;
    let rows = sqlx::query(COLUMNS_SQL)
        .fetch_all(&mut database)
        .await
        .map_err(db_error)?;

    let mut tables: BTreeMap<(String, String), Vec<ColumnSchema>> = BTreeMap::new();
    let mut unsupported: HashSet<(String, String)> = HashSet::new();
    for row in rows {
        let schema: String = get(&row, "schema_name")?.unwrap_or_default();
        let table: String = get(&row, "table_name")?.unwrap_or_default();
        let name: String = get(&row, "column_name")?.unwrap_or_default();
        let type_name: String = get(&row, "type_name")?.unwrap_or_default();
        let modifier: i32 = get(&row, "type_modifier")?.unwrap_or(-1);
        let nullable: bool = get(&row, "nullable")?.unwrap_or(true);

        // A dot would make `schema.table` ambiguous when it comes back as
        // the resource name.
        if schema.is_empty() || table.is_empty() || schema.contains('.') || table.contains('.') {
            continue;
        }
        let key = (schema, table);
        if unsupported.contains(&key) {
            continue;
        }
        let Some(logical_type) = column_type(&type_name, modifier) else {
            unsupported.insert(key);
            continue;
        };
        tables.entry(key).or_default().push(ColumnSchema {
            name,
            logical_type,
            nullable,
        });
    }
    for key in unsupported {
        tables.remove(&key);
    }

    let mut resources = Vec::with_capacity(tables.len());
    for ((schema, table), columns) in tables {
        if columns.is_empty() {
            continue;
        }
        let primary_key = primary_key(&mut database, &schema, &table).await?;
        resources.push(Resource {
            resource: format!("{schema}.{table}"),
            kind: ResourceKind::Table,
            write_mode: WriteMode::Replace,
            schema: Some(columns),
            primary_key,
        });
    }

    let fingerprint = sha256_hex(&serde_json::to_vec(&resources).map_err(|error| {
        ConnectorError::new(
            ledger_connector_protocol::ErrorCode::Internal,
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

/// Extracts a full snapshot of one resource into the extraction sink.
pub(crate) async fn extract(
    request: &ExtractionRequest<'_>,
    auth: &ResolvedAuth,
    sink: &mut BatchSink,
) -> Result<ExtractOutcome, ConnectorError> {
    let mut database = connect(request.connection, auth, RunKind::Analysis).await?;
    let (schema, table) = split_resource(request.resource)?;
    if request.schema.is_empty() {
        return Err(invalid("extraction requires a non-empty schema"));
    }
    let projection = request
        .schema
        .iter()
        .map(|column| quote(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    // Replace resources are read as one full snapshot, so the cursor of a
    // previous batch is not applied.
    let sql = format!(
        "SELECT {projection} FROM {}.{}",
        quote(schema),
        quote(table)
    );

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

/// Primary key of one table in key order.
async fn primary_key(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
) -> Result<Vec<String>, ConnectorError> {
    let rows = sqlx::query(PRIMARY_KEY_SQL)
        .bind(schema)
        .bind(table)
        .fetch_all(database)
        .await
        .map_err(db_error)?;
    let mut columns = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(name) = get::<String>(&row, "attname")? {
            columns.push(name);
        }
    }
    Ok(columns)
}
