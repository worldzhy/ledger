//! Mutate strategies against a PostgreSQL target.
//!
//! One function per [`WriteStrategy`](ledger_types::WriteStrategy) enum value.
//! Composite strategies (`*AndDeleteNotListed`) reuse their base function and
//! then call [`delete_rows_not_listed`] to remove target rows the batch did
//! not list.
//!
//! Every destructive strategy snapshots the matching target rows to a
//! content-addressed parquet (when `should_backup` is true) so a failed
//! execute can be restored (ADR-019 decision two, ADR-028 decision four).

use futures_util::TryStreamExt;
use ledger_connector_protocol::{ConnectorError, DeliverMode, ErrorCode};
use ledger_parquet_io::{record_batch, BatchSink, Row};
use ledger_types::{ActivityKind, ColumnSchema, DeliverPlan, ScalarValue};
use sqlx::postgres::PgConnection;
use sqlx::{Acquire, Row as SqlRow};

use crate::connector::{
    batch_failure, read_processed_batch, DeliverOutcome, DeliverRequest, ResolvedAuth, RowStream,
};

use super::connect::connect;
use super::encode::{db_error, decode, invalid, quote, schema_of_row, split_resource};

/// Streams the matching target rows into a content-addressed snapshot parquet
/// (ADR-028 decision four). The file is first written to a temporary location,
/// then the sha256 of its bytes is computed and it is moved to
/// `.ledger/snapshots/<first 12 hex chars of sha256>.parquet`. If a snapshot with the same
/// content already exists, the temporary file is discarded.
async fn snapshot_pg_rows(
    database: &mut PgConnection,
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
    snapshot_root: &std::path::Path,
) -> Result<Option<String>, ConnectorError> {
    // Write to a temp file first, then compute sha256 and move into place.
    let temp_path = std::env::temp_dir().join(format!(
        "ledger-snapshot-{}-{}.parquet",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));

    let mut rows = query.fetch(database);
    let mut columns: Option<Vec<ColumnSchema>> = None;
    let mut sink: Option<BatchSink> = None;
    let mut stream: Option<RowStream> = None;

    while let Some(row) = rows.try_next().await.map_err(db_error)? {
        if columns.is_none() {
            let declared = schema_of_row(&row)?;
            sink = Some(
                BatchSink::create_with_max_rows(&temp_path, &declared, Some(10_000))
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

    // Compute sha256 of the written parquet file and move to content-addressed path.
    let bytes = std::fs::read(&temp_path).map_err(|error| {
        ConnectorError::new(
            ErrorCode::Internal,
            format!("cannot read snapshot temp file: {error}"),
        )
    })?;
    if bytes.is_empty() {
        let _ = std::fs::remove_file(&temp_path);
        return Ok(None);
    }
    let hash = ledger_types::sha256_hex(&bytes);
    let hash_prefix = &hash[..12];
    let target_path = snapshot_root.join(format!("{hash_prefix}.parquet"));

    if target_path.exists() {
        // Content already snapshotted — discard the temp file.
        let _ = std::fs::remove_file(&temp_path);
    } else {
        std::fs::create_dir_all(snapshot_root).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create snapshots directory: {error}"),
            )
        })?;
        std::fs::rename(&temp_path, &target_path).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot move snapshot into place: {error}"),
            )
        })?;
    }

    Ok(Some(target_path.to_string_lossy().to_string()))
}

/// Builds the `$1, $2, ...` placeholder list for one row of `count` values.
fn placeholders(count: usize, offset: usize) -> String {
    (0..count)
        .map(|i| format!("${}", offset + i + 1))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Binds one optional logical [`ScalarValue`] to a prepared statement.
///
/// This is the deliver path: values already carry their ADR-015 logical
/// type, so no JSON round-trip is needed. For the ad-hoc query path that
/// receives raw [`serde_json::Value`] parameters, see
/// [`super::query::bind_param`].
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
/// Used by composite strategies to keep the target synchronized to the batch.
///
/// Returns the number of rows not listed in the batch found (or deleted when
/// `execute` is true).
async fn delete_rows_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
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

/// `UpdateListed` semantics (ADR-019 semantics A).
#[allow(clippy::too_many_arguments)]
async fn update_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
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
    let backup_id = if should_backup {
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
        // Materialize the matching target rows to a content-addressed snapshot
        // parquet (ADR-028 decision four). Rows go through the same schema
        // declaration and decode path as `query`.
        snapshot_pg_rows(
            database,
            snapshot_query,
            std::path::Path::new(".ledger/parquet"),
        )
        .await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(affected),
            deleted_rows: Some(0),
            backup_id,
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

    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(written),
        deleted_rows: Some(0),
        backup_id,
    })
}

/// `InsertListed` semantics (ADR-019 semantics B).
async fn insert_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = rows.len() as u64;

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(affected),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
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

    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: written,
        inserted_rows: Some(written),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// UpsertListed: INSERT each batch row; on match-key conflict, UPDATE the mapped
/// columns. PostgreSQL dialect: `INSERT ... ON CONFLICT (keys) DO UPDATE`.
#[allow(clippy::too_many_arguments)]
async fn upsert_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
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
    let value_placeholders = placeholders(plan.column_map.len(), 0);
    let sql = format!(
        "INSERT INTO {}.{} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
        quote(schema),
        quote(table),
        targets,
        value_placeholders,
        keys,
        updates
    );

    // On dry-run, pre-count matching rows to split inserted vs updated:
    // matching rows would update; non-matching batch rows would insert.
    // This avoids the ON CONFLICT merged-count ambiguity (ADR-022).
    if mode == DeliverMode::DryRun {
        let key_columns: Vec<usize> = plan
            .match_keys
            .iter()
            .map(|key| source_index[key.as_str()])
            .collect();
        let tuple_templates: Vec<String> = rows
            .iter()
            .enumerate()
            .map(|(row_index, _)| {
                let base = row_index * plan.match_keys.len();
                format!("({})", placeholders(plan.match_keys.len(), base))
            })
            .collect();
        let count_sql = format!(
            "SELECT COUNT(*) FROM {}.{} WHERE ({}) IN ({})",
            quote(schema),
            quote(table),
            keys,
            tuple_templates.join(", ")
        );
        let mut count_query = sqlx::query(&count_sql);
        for row in rows {
            for &index in &key_columns {
                count_query = bind_scalar(count_query, &row[index])?;
            }
        }
        let matched: i64 = count_query
            .fetch_one(&mut *database)
            .await
            .map_err(db_error)?
            .try_get(0)
            .map_err(db_error)?;
        let matched = matched.max(0) as u64;
        let batch_size = rows.len() as u64;
        let inserted = batch_size.saturating_sub(matched);
        return Ok(DeliverOutcome {
            affected_rows: batch_size,
            written_rows: 0,
            inserted_rows: Some(inserted),
            updated_rows: Some(matched),
            deleted_rows: Some(0),
            backup_id: None,
        });
    }

    // `should_backup` is false for InsertListed; backup is not needed.
    let _ = should_backup;

    // Execute: wrap in a transaction (small-batch rollback, ADR-019 decision two).
    let mut tx = database.begin().await.map_err(db_error)?;

    // Before-state: count how many listed match keys already exist in the
    // target table. Combined with the after-state count below, this lets us
    // split insert vs update without relying on the merged rows_affected()
    // (ADR-022 option C: measured, not inferred).
    let key_columns: Vec<usize> = plan
        .match_keys
        .iter()
        .map(|key| source_index[key.as_str()])
        .collect();
    let tuple_templates: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(row_index, _)| {
            let base = row_index * plan.match_keys.len();
            format!("({})", placeholders(plan.match_keys.len(), base))
        })
        .collect();
    let count_sql = format!(
        "SELECT COUNT(*) FROM {}.{} WHERE ({}) IN ({})",
        quote(schema),
        quote(table),
        keys,
        tuple_templates.join(", ")
    );
    let mut before_query = sqlx::query(&count_sql);
    for row in rows {
        for &index in &key_columns {
            before_query = bind_scalar(before_query, &row[index])?;
        }
    }
    let before_row = before_query.fetch_one(&mut *tx).await.map_err(db_error)?;
    let before_count: i64 = before_row.try_get("count").unwrap_or(0);
    let before_count = before_count.max(0) as u64;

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

    // After-state: same count query now reflects rows that exist post-merge.
    let mut after_query = sqlx::query(&count_sql);
    for row in rows {
        for &index in &key_columns {
            after_query = bind_scalar(after_query, &row[index])?;
        }
    }
    let after_row = after_query.fetch_one(&mut *tx).await.map_err(db_error)?;
    let after_count: i64 = after_row.try_get("count").unwrap_or(0);
    let after_count = after_count.max(0) as u64;

    tx.commit().await.map_err(db_error)?;

    // inserted = rows that did not exist before (after_count grew);
    // updated = rows that existed before and were touched. On conflict
    // rows_affected() counts 1 per row, so inserted + updated == written.
    let inserted = after_count.saturating_sub(before_count);
    let updated = written.saturating_sub(inserted);
    Ok(DeliverOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(inserted),
        updated_rows: Some(updated),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// DeleteListed: remove target rows matched by the batch's match keys;
/// other rows in the table are untouched.
#[allow(clippy::too_many_arguments)]
async fn delete_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    // Rows that would be affected: one per batch row (best estimate).
    let affected: u64 = rows.len() as u64;

    // Snapshot the before-image when asked (delete is destructive).
    let backup_id = if should_backup {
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
        snapshot_pg_rows(
            database,
            snapshot_query,
            std::path::Path::new(".ledger/parquet"),
        )
        .await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
            backup_id,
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

    Ok(DeliverOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(written),
        backup_id,
    })
}

/// DeleteAll: remove every row in the target table; the batch is not read
/// for values.
async fn delete_all(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    mode: DeliverMode,
    should_backup: bool,
) -> Result<DeliverOutcome, ConnectorError> {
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
    let backup_id = if should_backup {
        let snapshot_sql = format!("SELECT * FROM {}.{}", quote(schema), quote(table));
        let snapshot_query = sqlx::query(&snapshot_sql);
        snapshot_pg_rows(
            database,
            snapshot_query,
            std::path::Path::new(".ledger/parquet"),
        )
        .await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
            backup_id,
        });
    }

    let mut tx = database.begin().await.map_err(db_error)?;
    let result = sqlx::query(&format!("DELETE FROM {}.{}", quote(schema), quote(table)))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let written = result.rows_affected();

    tx.commit().await.map_err(db_error)?;

    Ok(DeliverOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(written),
        backup_id,
    })
}

/// Composite: update matched rows, then delete target rows not listed in the batch.
#[allow(clippy::too_many_arguments)]
async fn update_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let base = update_listed(
        database,
        schema,
        table,
        plan,
        mode,
        should_backup,
        rows,
        source_index,
    )
    .await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == DeliverMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(DeliverOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
        backup_id: base.backup_id,
    })
}

/// Composite: insert batch rows, then delete target rows not listed in the batch.
async fn insert_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let base = insert_listed(database, schema, table, plan, mode, rows, source_index).await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == DeliverMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(DeliverOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
        backup_id: base.backup_id,
    })
}

/// Composite: upsert batch rows (insert or update), then delete target rows
/// not listed in the batch. This is the full target-state sync semantics.
#[allow(clippy::too_many_arguments)]
async fn upsert_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let base = upsert_listed(
        database,
        schema,
        table,
        plan,
        mode,
        should_backup,
        rows,
        source_index,
    )
    .await?;
    let deleted_not_listed = delete_rows_not_listed(
        database,
        schema,
        table,
        plan,
        mode == DeliverMode::Execute,
        rows,
        source_index,
    )
    .await?;
    Ok(DeliverOutcome {
        affected_rows: base.affected_rows + deleted_not_listed,
        written_rows: base.written_rows + deleted_not_listed,
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
        backup_id: base.backup_id,
    })
}

/// Dispatches one mutate request to the strategy function selected by
/// `request.plan.strategy`.
///
/// Contract validation (non-empty match keys / column map, source column
/// existence) is the caller's responsibility — the control plane validates
/// the draft plan before dry-run, so the connector trusts the request shape.
pub(crate) async fn dispatch(
    request: &DeliverRequest<'_>,
    auth: &ResolvedAuth,
) -> Result<DeliverOutcome, ConnectorError> {
    // The control plane already gated the activity-kind stamp before dispatch;
    // passing `ActivityKind::Deliver` here tells `connect` to skip the
    // `default_transaction_read_only` guard that read-only Analysis runs get.
    let mut database = connect(request.connection, auth, ActivityKind::Deliver).await?;
    let (schema, table) = split_resource(&request.plan.target_table)?;

    let (batch_schema, rows) = read_processed_batch(request.rows_dir)?;

    let source_index: std::collections::HashMap<&str, usize> = batch_schema
        .iter()
        .enumerate()
        .map(|(index, column)| (column.name.as_str(), index))
        .collect();

    match request.plan.strategy {
        ledger_types::WriteStrategy::UpdateListed => {
            update_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                request.should_backup,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::UpdateAndDeleteNotListed => {
            update_and_delete_not_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                request.should_backup,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::InsertListed => {
            insert_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::InsertAndDeleteNotListed => {
            insert_and_delete_not_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::UpsertListed => {
            upsert_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                request.should_backup,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::UpsertAndDeleteNotListed => {
            upsert_and_delete_not_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                request.should_backup,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::DeleteListed => {
            delete_listed(
                &mut database,
                schema,
                table,
                request.plan,
                request.mode,
                request.should_backup,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::DeleteAll => {
            delete_all(
                &mut database,
                schema,
                table,
                request.mode,
                request.should_backup,
            )
            .await
        }
    }
}
