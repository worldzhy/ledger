//! PostgreSQL connector (ADR-011, ADR-015).
//!
//! Tables are catalogued from `pg_catalog`, read as full snapshots and queried
//! read-only. Every value is normalized to the logical types of ADR-015 before
//! it reaches the host's Parquet sink; the control plane never converts.
//!
//! Tables with a column outside the logical type set (arrays, enums, domains,
//! unbounded numerics) are left out of the catalog instead of failing the whole
//! discovery.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use futures_util::TryStreamExt;
use ledger_batch::{read_table, record_batch, BatchSink, Row};
use ledger_connector_protocol::{ConnectorError, ErrorCode, WriteBackMode};
use ledger_core::{
    sha256_hex, BatchStrategy, Catalog, ColumnSchema, Connection, ConnectionKind, LogicalType,
    Resource, ResourceKind, ScalarValue, WriteBackPlan, WriteMode,
};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow};
use sqlx::types::BigDecimal;
use sqlx::{Column, Connection as SqlConnection, Executor, Row as SqlRow, TypeInfo};

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ReadOutcome, ResolvedAuth, RowStream, WriteBackOutcome, WriteBackRequest,
};

/// A connection attempt should fail visibly, not stall the host.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Postgres table connector.
pub struct Postgres;

#[async_trait]
impl Connector for Postgres {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Postgres
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        let mut database = connect(connection, auth).await?;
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
            if schema.is_empty() || table.is_empty() || schema.contains('.') || table.contains('.')
            {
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
                // statement instead. A decimal without a row has no observed
                // scale; the declared schema then uses scale zero.
                let described = database.describe(request.sql).await.map_err(db_error)?;
                let columns = schema_of_definition(described.columns(), |_| 0)?;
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
        // helper forces `default_transaction_read_only` on. The control plane
        // already gated the run-type stamp before dispatch; PostgreSQL supports
        // writes, so a stamped pass opens a writable connection here.
        let mut database = connect_writable(request.connection, auth).await?;
        let (schema, table) = split_resource(&request.plan.target_table)?;
        let (batch_schema, rows) = read_processed_batch(request.batch_dir)?;

        if request.plan.match_keys.is_empty() {
            return Err(invalid("write-back plan requires at least one match key"));
        }
        if request.plan.column_map.is_empty() {
            return Err(invalid(
                "write-back plan requires at least one column mapping",
            ));
        }

        let source_index: std::collections::HashMap<&str, usize> = batch_schema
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
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::UpdateAndDeleteNotListed => {
                write_back_update_and_delete_not_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::InsertListed => {
                write_back_insert_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::InsertAndDeleteNotListed => {
                write_back_insert_and_delete_not_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::UpsertListed => {
                write_back_upsert_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::UpsertAndDeleteNotListed => {
                write_back_upsert_and_delete_not_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::DeleteListed => {
                write_back_delete_listed(
                    &mut database,
                    &schema,
                    &table,
                    request.plan,
                    request.mode,
                    request.snapshot_dir,
                    &rows,
                    &source_index,
                )
                .await
            }
            BatchStrategy::DeleteAll => {
                write_back_delete_all(
                    &mut database,
                    &schema,
                    &table,
                    request.mode,
                    request.snapshot_dir,
                )
                .await
            }
        }
    }
}

/// Reads the processed Parquet batch the plan writes from.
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

/// Streams the matching target rows into `before.parquet` for rollback
/// (ADR-019 decision two). Declares the schema from the first row and decodes
/// every column through the same logical-type mapping as the query path.
async fn snapshot_pg_rows(
    database: &mut PgConnection,
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
    path: &std::path::Path,
) -> Result<(), ConnectorError> {
    let mut rows = query.fetch(database);
    let mut columns: Option<Vec<ColumnSchema>> = None;
    let mut sink: Option<BatchSink> = None;
    let mut stream: Option<RowStream> = None;

    while let Some(row) = rows.try_next().await.map_err(db_error)? {
        if columns.is_none() {
            let declared = schema_of_row(&row)?;
            sink = Some(
                BatchSink::create_with_max_rows(path, &declared, Some(10_000))
                    .map_err(batch_failure)?,
            );
            stream = Some(RowStream::new());
            columns = Some(declared);
        }
        let declared = columns.as_ref().expect("schema was just declared");
        let mut values = Vec::with_capacity(declared.len());
        for (index, column) in declared.iter().enumerate() {
            values.push(decode(&row, index, &column.logical_type)?);
        }
        let declared_owned = declared.clone();
        stream
            .as_mut()
            .expect("stream follows schema declaration")
            .push(values, |rows| {
                let batch = record_batch(&declared_owned, rows).map_err(batch_failure)?;
                sink.as_mut()
                    .expect("sink follows schema declaration")
                    .write(&batch)
                    .map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
    }
    drop(rows);
    if let Some(sink) = sink {
        let _ = stream;
        sink.finish().map_err(batch_failure)?;
    }
    Ok(())
}

/// Builds the `$1, $2, ...` placeholder list for one row of `count` values.
fn placeholders(count: usize, offset: usize) -> String {
    (0..count)
        .map(|i| format!("${}", offset + i + 1))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `UpdateListed` semantics (ADR-019 semantics A).
async fn write_back_update_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &ledger_core::WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    // Count affected rows on the target.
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
    // Build `($1, $2), ($3, $4), ...` tuples.
    let mut tuple_templates = String::new();
    for (row_index, _) in rows.iter().enumerate() {
        let base = row_index * plan.match_keys.len();
        if row_index > 0 {
            tuple_templates.push_str(", ");
        }
        tuple_templates.push_str(&format!("({})", placeholders(plan.match_keys.len(), base)));
    }
    let count_sql = format!(
        "SELECT COUNT(*) FROM {}.{} WHERE ({}) IN ({})",
        quote(schema),
        quote(table),
        quoted_keys,
        tuple_templates
    );
    let mut count_query = sqlx::query(&count_sql);
    for row in rows {
        for &index in &key_columns {
            count_query = bind_scalar(count_query, &row[index])?;
        }
    }
    let affected: i64 = count_query
        .fetch_one(&mut *database)
        .await
        .map_err(db_error)?
        .try_get(0)
        .map_err(db_error)?;
    let affected = affected.max(0) as u64;

    // Snapshot the before-image when asked.
    let before_image_path = if let Some(dir) = snapshot_dir {
        std::fs::create_dir_all(dir).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create snapshot directory: {error}"),
            )
        })?;
        let snapshot_sql = format!(
            "SELECT * FROM {}.{} WHERE ({}) IN ({})",
            quote(schema),
            quote(table),
            quoted_keys,
            tuple_templates
        );
        let mut snapshot_query = sqlx::query(&snapshot_sql);
        for row in rows {
            for &index in &key_columns {
                snapshot_query = bind_scalar(snapshot_query, &row[index])?;
            }
        }
        // Materialize the matching target rows to Parquet so a bad execute
        // can be undone (ADR-019 decision two). Rows go through the same
        // schema declaration and decode path as `query`.
        let snapshot_path = std::path::Path::new(dir).join("before.parquet");
        snapshot_pg_rows(database, snapshot_query, &snapshot_path).await?;
        Some(snapshot_path.to_string_lossy().to_string())
    } else {
        None
    };

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path,
        });
    }

    // Execute: wrap in a transaction (small-batch rollback, ADR-019 decision two).
    let mut tx = database.begin().await.map_err(db_error)?;
    let set_assignments = plan
        .column_map
        .iter()
        .enumerate()
        .map(|(i, mapping)| format!("{} = ${}", quote(&mapping.target), i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    // Match keys occupy the next placeholder positions.
    let key_placeholders = (0..plan.match_keys.len())
        .map(|i| format!("${}", plan.column_map.len() + i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "UPDATE {}.{} SET {} WHERE ({}) = ({})",
        quote(schema),
        quote(table),
        set_assignments,
        quoted_keys,
        key_placeholders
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
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &ledger_core::WriteBackPlan,
    mode: WriteBackMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let affected = rows.len() as u64;

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path: None,
        });
    }

    let targets = plan
        .column_map
        .iter()
        .map(|mapping| quote(&mapping.target))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = placeholders(plan.column_map.len(), 0);
    let sql = format!(
        "INSERT INTO {}.{} ({}) VALUES ({})",
        quote(schema),
        quote(table),
        targets,
        placeholders
    );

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
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    value: &'q Option<ScalarValue>,
) -> Result<sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>, ConnectorError> {
    Ok(match value {
        None => query.bind(Option::<String>::None),
        Some(ScalarValue::Boolean(value)) => query.bind(*value),
        Some(ScalarValue::Int64(value)) => query.bind(*value),
        Some(ScalarValue::Double(value)) => query.bind(*value),
        Some(ScalarValue::String(value)) => query.bind(value.clone()),
        Some(ScalarValue::Binary(value)) => query.bind(value.clone()),
        other => {
            return Err(invalid(format!(
                "cannot bind scalar `{other:?}` as a PostgreSQL parameter"
            )))
        }
    })
}

/// Counts or deletes target rows whose match key is NOT listed in the batch.
/// Used by composite strategies (UpsertAndDeleteNotListed,
/// *AndDeleteNotListed) to keep the target synchronized to the batch.
///
/// Returns the number of rows not listed in the batch found (or deleted when executed).
async fn delete_rows_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    execute: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<u64, ConnectorError> {
    let quoted_keys = plan
        .match_keys
        .iter()
        .map(|key| quote(key))
        .collect::<Vec<_>>()
        .join(", ");
    let mut tuple_templates = String::new();
    for (row_index, _) in rows.iter().enumerate() {
        let base = row_index * plan.match_keys.len();
        if row_index > 0 {
            tuple_templates.push_str(", ");
        }
        tuple_templates.push_str(&format!("({})", placeholders(plan.match_keys.len(), base)));
    }
    let key_columns: Vec<usize> = plan
        .match_keys
        .iter()
        .map(|key| source_index[key.as_str()])
        .collect();

    if !execute {
        // Count mode: how many target rows are NOT listed in the batch.
        let count_sql = format!(
            "SELECT COUNT(*) FROM {}.{} WHERE ({}) NOT IN ({})",
            quote(schema),
            quote(table),
            quoted_keys,
            tuple_templates
        );
        let mut count_query = sqlx::query(&count_sql);
        for row in rows {
            for &index in &key_columns {
                count_query = bind_scalar(count_query, &row[index])?;
            }
        }
        let count: i64 = count_query
            .fetch_one(&mut *database)
            .await
            .map_err(db_error)?
            .try_get(0)
            .map_err(db_error)?;
        return Ok(count.max(0) as u64);
    }

    // Execute mode: delete the rows not listed in the batch.
    let delete_sql = format!(
        "DELETE FROM {}.{} WHERE ({}) NOT IN ({})",
        quote(schema),
        quote(table),
        quoted_keys,
        tuple_templates
    );
    let mut delete_query = sqlx::query(&delete_sql);
    for row in rows {
        for &index in &key_columns {
            delete_query = bind_scalar(delete_query, &row[index])?;
        }
    }
    let result = delete_query
        .execute(&mut *database)
        .await
        .map_err(db_error)?;
    Ok(result.rows_affected())
}

/// UpsertListed: INSERT each batch row; on match-key conflict, UPDATE the mapped
/// columns. PostgreSQL dialect: `INSERT ... ON CONFLICT (keys) DO UPDATE`.
async fn write_back_upsert_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let targets = plan
        .column_map
        .iter()
        .map(|mapping| quote(&mapping.target))
        .collect::<Vec<_>>()
        .join(", ");
    let keys = plan
        .match_keys
        .iter()
        .map(|key| quote(key))
        .collect::<Vec<_>>()
        .join(", ");
    let updates = plan
        .column_map
        .iter()
        .map(|mapping| {
            format!(
                "{} = EXCLUDED.{}",
                quote(&mapping.target),
                quote(&mapping.target)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = placeholders(plan.column_map.len(), 0);
    let sql = format!(
        "INSERT INTO {}.{} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
        quote(schema),
        quote(table),
        targets,
        placeholders,
        keys,
        updates
    );

    let affected = if mode == WriteBackMode::DryRun {
        rows.len() as u64
    } else {
        0
    };

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path: None,
        });
    }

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
        affected_rows: written,
        written_rows: written,
        before_image_path: None,
    })
}

/// DeleteListed: remove target rows matched by the batch's match keys;
/// other rows in the table are untouched.
async fn write_back_delete_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    // Rows that would be affected: one per batch row (best estimate).
    let affected: u64 = rows.len() as u64;

    // Snapshot the before-image when asked (delete is destructive).
    let before_image_path = if let Some(dir) = snapshot_dir {
        std::fs::create_dir_all(dir).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create snapshot directory: {error}"),
            )
        })?;
        let quoted_keys = plan
            .match_keys
            .iter()
            .map(|key| quote(key))
            .collect::<Vec<_>>()
            .join(", ");
        let mut tuple_templates = String::new();
        for (row_index, _) in rows.iter().enumerate() {
            let base = row_index * plan.match_keys.len();
            if row_index > 0 {
                tuple_templates.push_str(", ");
            }
            tuple_templates.push_str(&format!("({})", placeholders(plan.match_keys.len(), base)));
        }
        let snapshot_sql = format!(
            "SELECT * FROM {}.{} WHERE ({}) IN ({})",
            quote(schema),
            quote(table),
            quoted_keys,
            tuple_templates
        );
        let mut snapshot_query = sqlx::query(&snapshot_sql);
        let key_columns: Vec<usize> = plan
            .match_keys
            .iter()
            .map(|key| source_index[key.as_str()])
            .collect();
        for row in rows {
            for &index in &key_columns {
                snapshot_query = bind_scalar(snapshot_query, &row[index])?;
            }
        }
        let snapshot_path = std::path::Path::new(dir).join("before.parquet");
        snapshot_pg_rows(database, snapshot_query, &snapshot_path).await?;
        Some(snapshot_path.to_string_lossy().to_string())
    } else {
        None
    };

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path,
        });
    }

    let mut tx = database.begin().await.map_err(db_error)?;

    // Delete rows whose match key appears in the batch.
    let where_clause = plan
        .match_keys
        .iter()
        .map(|key| format!("{} = ?", quote(key)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let delete_sql = format!(
        "DELETE FROM {}.{} WHERE {}",
        quote(schema),
        quote(table),
        where_clause
    );
    let mut written = 0u64;
    for row in rows {
        let mut query = sqlx::query(&delete_sql);
        for key in &plan.match_keys {
            let index = source_index[key.as_str()];
            query = bind_scalar(query, &row[index])?;
        }
        let result = query.execute(&mut *tx).await.map_err(db_error)?;
        written += result.rows_affected();
    }

    tx.commit().await.map_err(db_error)?;

    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        before_image_path,
    })
}

/// DeleteAll: remove every row in the target table; the batch is not read
/// for values.
async fn write_back_delete_all(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
) -> Result<WriteBackOutcome, ConnectorError> {
    // Count rows that would be affected.
    let count: (i64,) = sqlx::query_as(&format!(
        "SELECT COUNT(*) FROM {}.{}",
        quote(schema),
        quote(table)
    ))
    .fetch_one(&mut *database)
    .await
    .map_err(db_error)?;
    let affected = count.0 as u64;

    // Snapshot the before-image when asked (delete is destructive).
    let before_image_path = if let Some(dir) = snapshot_dir {
        std::fs::create_dir_all(dir).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create snapshot directory: {error}"),
            )
        })?;
        let snapshot_sql = format!("SELECT * FROM {}.{}", quote(schema), quote(table));
        let snapshot_query = sqlx::query(&snapshot_sql);
        let snapshot_path = std::path::Path::new(dir).join("before.parquet");
        snapshot_pg_rows(database, snapshot_query, &snapshot_path).await?;
        Some(snapshot_path.to_string_lossy().to_string())
    } else {
        None
    };

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            before_image_path,
        });
    }

    let mut tx = database.begin().await.map_err(db_error)?;
    let result = sqlx::query(&format!("DELETE FROM {}.{}", quote(schema), quote(table)))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let written = result.rows_affected();

    tx.commit().await.map_err(db_error)?;

    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        before_image_path,
    })
}

/// Composite: update matched rows, then delete target rows not listed in the batch.
async fn write_back_update_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let base = write_back_update_listed(
        database,
        schema,
        table,
        plan,
        mode,
        snapshot_dir,
        rows,
        source_index,
    )
    .await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == WriteBackMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(WriteBackOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        before_image_path: base.before_image_path,
    })
}

/// Composite: insert batch rows, then delete target rows not listed in the batch.
async fn write_back_insert_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let base =
        write_back_insert_listed(database, schema, table, plan, mode, rows, source_index).await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == WriteBackMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(WriteBackOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        before_image_path: base.before_image_path,
    })
}

/// Composite: upsert batch rows (insert or update), then delete target rows
/// not listed in the batch. This is the full target-state sync semantics.
async fn write_back_upsert_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    snapshot_dir: Option<&str>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let base = write_back_upsert_listed(
        database,
        schema,
        table,
        plan,
        mode,
        snapshot_dir,
        rows,
        source_index,
    )
    .await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == WriteBackMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(WriteBackOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        before_image_path: base.before_image_path,
    })
}

/// Builds a writable connection — the counterpart of `connect()` for write-back.
async fn connect_writable(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<PgConnection, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if !(dsn.starts_with("postgres://") || dsn.starts_with("postgresql://")) {
        return Err(invalid(
            "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
        ));
    }
    let options: PgConnectOptions = dsn
        .parse()
        .map_err(|_| invalid("the PostgreSQL DSN could not be parsed"))?;
    let database = tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectorError::new(ErrorCode::Timeout, "connecting to PostgreSQL timed out"))?
        .map_err(db_error)?;
    Ok(database)
}

/// Binds one JSON parameter positionally.
///
/// Scalars keep their native type; arrays and objects travel as JSONB and null
/// as text NULL, which mirrors the previous in-process behavior.
fn bind_param<'q>(
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    param: &'q Value,
) -> Result<sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>, ConnectorError> {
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
/// Every read-only run opens the target inside `default_transaction_read_only`
/// (ADR-019 decision three), so this path is safe for any connection.
async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<PgConnection, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if !(dsn.starts_with("postgres://") || dsn.starts_with("postgresql://")) {
        return Err(invalid(
            "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
        ));
    }
    let options: PgConnectOptions = dsn
        .parse()
        .map_err(|_| invalid("the PostgreSQL DSN could not be parsed"))?;
    let mut database = tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectorError::new(ErrorCode::Timeout, "connecting to PostgreSQL timed out"))?
        .map_err(db_error)?;
    sqlx::query("SET default_transaction_read_only = on")
        .execute(&mut database)
        .await
        .map_err(db_error)?;
    Ok(database)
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

/// Maps a PostgreSQL type to an ADR-015 logical type, or `None` when it is
/// outside the v1 set.
fn column_type(name: &str, modifier: i32) -> Option<LogicalType> {
    Some(match name {
        "bool" => LogicalType::Boolean,
        "int2" | "int4" | "int8" => LogicalType::Int64,
        "float4" | "float8" => LogicalType::Double,
        "numeric" => decimal_type(modifier)?,
        "text" | "varchar" | "bpchar" | "name" => LogicalType::String,
        "bytea" => LogicalType::Binary,
        "date" => LogicalType::Date,
        "timestamp" => LogicalType::TimestampWithoutTimezone,
        "timestamptz" => LogicalType::TimestampWithTimezone,
        _ => return None,
    })
}

/// Declared precision and scale of a `numeric` column.
///
/// An unconstrained `numeric` has no precision, so it stays outside the v1
/// logical type set instead of being guessed.
fn decimal_type(modifier: i32) -> Option<LogicalType> {
    if modifier < 4 {
        return None;
    }
    let adjusted = modifier - 4;
    let precision = ((adjusted >> 16) & 0xFFFF) as u32;
    let raw_scale = adjusted & 0x7FF;
    let scale = if raw_scale & 0x400 != 0 {
        raw_scale - 0x800
    } else {
        raw_scale
    };
    if !(1..=38).contains(&precision) || !(-128..=127).contains(&scale) {
        return None;
    }
    Some(LogicalType::Decimal { precision, scale })
}

fn schema_of_row(row: &PgRow) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut scales = Vec::with_capacity(row.columns().len());
    for index in 0..row.columns().len() {
        let scale = row
            .try_get::<Option<BigDecimal>, _>(index)
            .ok()
            .flatten()
            // sqlx reports decimal scale in multiples of four and keeps
            // trailing zeros, so the normalized value is the narrowest scale
            // that still represents the same number exactly.
            .map(|value| value.normalized().as_bigint_and_exponent().1 as i32)
            .unwrap_or(0);
        scales.push(scale);
    }
    schema_of_definition(row.columns(), |index| scales[index])
}

/// Builds the query result schema from column metadata. `scale_of` supplies the
/// observed decimal scale; metadata does not carry `typmod`.
fn schema_of_definition<F>(
    definitions: &[sqlx::postgres::PgColumn],
    scale_of: F,
) -> Result<Vec<ColumnSchema>, ConnectorError>
where
    F: Fn(usize) -> i32,
{
    let mut columns = Vec::with_capacity(definitions.len());
    for (index, definition) in definitions.iter().enumerate() {
        let name = definition.name().to_string();
        // `type_info().name()` reports SQL names in upper case (`INT8`).
        let pg = definition.type_info().name().to_ascii_lowercase();
        let logical_type = match pg.as_str() {
            "numeric" => LogicalType::Decimal {
                precision: 38,
                scale: scale_of(index),
            },
            other => match column_type(other, -1) {
                Some(LogicalType::Decimal { .. }) => LogicalType::Decimal {
                    precision: 38,
                    scale: scale_of(index),
                },
                Some(logical_type) => logical_type,
                None => {
                    return Err(ConnectorError::new(
                        ErrorCode::UnsupportedType,
                        format!("query column `{name}` has unsupported type `{other}`"),
                    ))
                }
            },
        };
        columns.push(ColumnSchema {
            name,
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

/// Reads one cell and normalizes it to the expected logical type.
fn decode(
    row: &PgRow,
    index: usize,
    expected: &LogicalType,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let column = &row.columns()[index];
    // `type_info().name()` reports SQL names in upper case (`INT8`).
    let pg = column.type_info().name().to_ascii_lowercase();
    let mismatch = || {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` has type `{pg}`, expected {}",
                column.name(),
                label(expected)
            ),
        )
    };
    match expected {
        LogicalType::Boolean => match pg.as_str() {
            "bool" => Ok(get_at::<bool>(row, index)?.map(ScalarValue::Boolean)),
            _ => Err(mismatch()),
        },
        LogicalType::Int64 => match pg.as_str() {
            "int2" => Ok(get_at::<i16>(row, index)?.map(|value| ScalarValue::Int64(value.into()))),
            "int4" => Ok(get_at::<i32>(row, index)?.map(|value| ScalarValue::Int64(value.into()))),
            "int8" => Ok(get_at::<i64>(row, index)?.map(ScalarValue::Int64)),
            _ => Err(mismatch()),
        },
        LogicalType::Double => match pg.as_str() {
            "float4" => {
                Ok(get_at::<f32>(row, index)?.map(|value| ScalarValue::Double(value.into())))
            }
            "float8" => Ok(get_at::<f64>(row, index)?.map(ScalarValue::Double)),
            _ => Err(mismatch()),
        },
        LogicalType::Decimal { precision, scale } => match pg.as_str() {
            "numeric" => Ok(get_at::<BigDecimal>(row, index)?
                .map(|value| decimal(value, *precision, *scale))
                .transpose()?),
            _ => Err(mismatch()),
        },
        LogicalType::String => match pg.as_str() {
            "text" | "varchar" | "bpchar" | "name" => {
                Ok(get_at::<String>(row, index)?.map(ScalarValue::String))
            }
            _ => Err(mismatch()),
        },
        LogicalType::Binary => match pg.as_str() {
            "bytea" => Ok(get_at::<Vec<u8>>(row, index)?.map(ScalarValue::Binary)),
            _ => Err(mismatch()),
        },
        LogicalType::Date => match pg.as_str() {
            "date" => Ok(get_at::<NaiveDate>(row, index)?
                .map(|value| {
                    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
                    let days = value.signed_duration_since(epoch).num_days();
                    i32::try_from(days)
                        .map(ScalarValue::Date)
                        .map_err(|_| out_of_range("date"))
                })
                .transpose()?),
            _ => Err(mismatch()),
        },
        LogicalType::TimestampWithoutTimezone => match pg.as_str() {
            "timestamp" => Ok(get_at::<NaiveDateTime>(row, index)?.map(|value| {
                ScalarValue::TimestampWithoutTimezone(value.and_utc().timestamp_micros())
            })),
            _ => Err(mismatch()),
        },
        LogicalType::TimestampWithTimezone => match pg.as_str() {
            "timestamptz" => Ok(get_at::<DateTime<Utc>>(row, index)?
                .map(|value| ScalarValue::TimestampWithTimezone(value.timestamp_micros()))),
            _ => Err(mismatch()),
        },
    }
}

/// Normalizes a decimal value to the schema's precision and scale.
fn decimal(value: BigDecimal, precision: u32, scale: i32) -> Result<ScalarValue, ConnectorError> {
    let rescaled = value.with_scale(scale as i64);
    let (unscaled, _) = rescaled.as_bigint_and_exponent();
    let unscaled = i128::try_from(unscaled).map_err(|_| out_of_range("decimal"))?;
    let digits = if unscaled == 0 {
        1
    } else {
        unscaled.unsigned_abs().to_string().len() as u32
    };
    if digits > precision {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("decimal value needs {digits} digits but the column declares {precision}"),
        ));
    }
    Ok(ScalarValue::Decimal { unscaled, scale })
}

fn get<T>(row: &PgRow, column: &str) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get::<Option<T>, _>(column).map_err(db_error)
}

fn get_at<T>(row: &PgRow, index: usize) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get::<Option<T>, _>(index).map_err(db_error)
}

fn split_resource(resource: &str) -> Result<(&str, &str), ConnectorError> {
    match resource.split_once('.') {
        Some((schema, table)) if !schema.is_empty() && !table.is_empty() => Ok((schema, table)),
        _ => Err(invalid(format!(
            "resource `{resource}` must be `schema.table`"
        ))),
    }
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

fn out_of_range(what: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::TypeOutOfRange,
        format!("a {what} value is outside the ADR-015 range"),
    )
}

/// Maps driver failures onto the shared vocabulary and removes credentials
/// from the message before it leaves the host.
fn db_error(error: sqlx::Error) -> ConnectorError {
    let code = match &error {
        sqlx::Error::Database(database) => match database.code().as_deref() {
            Some(sqlstate) if sqlstate.starts_with("28") => ErrorCode::Unauthorized,
            Some(sqlstate) if sqlstate.starts_with("42") => ErrorCode::InvalidRequest,
            _ => ErrorCode::Internal,
        },
        sqlx::Error::Io(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut => ErrorCode::Unreachable,
        _ => ErrorCode::Internal,
    };
    let mut text = error.to_string();
    for marker in ["password=", "user="] {
        if let Some(index) = text.find(marker) {
            text.truncate(index);
            text.push_str("<redacted>");
            break;
        }
    }
    ConnectorError::new(code, text)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconstrained_numeric_stays_outside_the_type_set() {
        assert_eq!(column_type("numeric", -1), None);
        assert_eq!(
            column_type("numeric", 4 + (10 << 16) + 2),
            Some(LogicalType::Decimal {
                precision: 10,
                scale: 2
            })
        );
    }

    #[test]
    fn unsupported_physical_types_are_rejected() {
        for name in ["jsonb", "uuid", "int4[]", "interval", "point"] {
            assert_eq!(column_type(name, -1), None, "{name}");
        }
    }

    #[test]
    fn wide_and_floating_integers_are_normalized() {
        assert_eq!(column_type("int2", -1), Some(LogicalType::Int64));
        assert_eq!(column_type("float4", -1), Some(LogicalType::Double));
        for name in ["timestamp", "timestamptz", "date", "bytea", "text"] {
            assert!(column_type(name, -1).is_some(), "{name}");
        }
    }

    #[test]
    fn identifiers_are_quoted_and_dots_split_the_resource() {
        assert_eq!(quote("orders"), "\"orders\"");
        assert_eq!(quote("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(
            split_resource("public.orders").expect("pair"),
            ("public", "orders")
        );
        assert!(split_resource("orders").is_err());
    }
}
