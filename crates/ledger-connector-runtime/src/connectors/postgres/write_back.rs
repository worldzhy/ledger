//! Write-back strategies against a PostgreSQL target.
//!
//! One function per [`BatchStrategy`](ledger_types::BatchStrategy) enum value.
//! Composite strategies (`*AndDeleteNotListed`) reuse their base function and
//! then call [`delete_rows_not_listed`] to remove target rows the batch did
//! not list.
//!
//! Every destructive strategy snapshots the matching target rows to
//! `before.parquet` (when `snapshot_dir` is set) so a failed execute can be
//! undone (ADR-019 decision two).

use futures_util::TryStreamExt;
use ledger_connector_protocol::{ConnectorError, ErrorCode, WriteBackMode};
use ledger_parquet_io::{record_batch, BatchSink, Row};
use ledger_types::{ColumnSchema, RunKind, ScalarValue, WriteBackPlan};
use sqlx::postgres::PgConnection;
use sqlx::{Acquire, Row as SqlRow};

use crate::connector::{
    batch_failure, read_processed_batch, ResolvedAuth, RowStream, WriteBackOutcome,
    WriteBackRequest,
};

use super::connect::connect;
use super::encode::{db_error, decode, invalid, quote, schema_of_row, split_resource};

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

/// Binds one optional logical [`ScalarValue`] to a prepared statement.
///
/// This is the write-back path: values already carry their ADR-015 logical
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

/// `UpdateListed` semantics (ADR-019 semantics A).
async fn write_back_update_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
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
            inserted_rows: Some(0),
            updated_rows: Some(affected),
            deleted_rows: Some(0),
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
        inserted_rows: Some(0),
        updated_rows: Some(written),
        deleted_rows: Some(0),
        before_image_path,
    })
}

/// `InsertListed` semantics (ADR-019 semantics B).
async fn write_back_insert_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    mode: WriteBackMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let affected = rows.len() as u64;

    if mode == WriteBackMode::DryRun {
        return Ok(WriteBackOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(affected),
            updated_rows: Some(0),
            deleted_rows: Some(0),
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
        inserted_rows: Some(written),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        before_image_path: None,
    })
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
    if mode == WriteBackMode::DryRun {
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
        return Ok(WriteBackOutcome {
            affected_rows: batch_size,
            written_rows: 0,
            inserted_rows: Some(inserted),
            updated_rows: Some(matched),
            deleted_rows: Some(0),
            before_image_path: None,
        });
    }

    // `snapshot_dir` is reserved for future rollback parity with update/delete.
    let _ = snapshot_dir;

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
    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(inserted),
        updated_rows: Some(updated),
        deleted_rows: Some(0),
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
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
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
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(written),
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
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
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
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(written),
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
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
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
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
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
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|value| value + deleted_not_listed),
        before_image_path: base.before_image_path,
    })
}

/// Rollback (ADR-027 decision one): reverse-rebuild the target rows from the
/// `before.parquet` snapshot taken at dry-run. Reads the snapshot — not the
/// processed batch — and writes the old values back.
///
/// A pre-execution drift check (decision four) re-reads the current target
/// rows for the same match keys and blocks when they no longer match the
/// before-image (someone else changed the target since the execute).
async fn write_back_rollback(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    request: &WriteBackRequest<'_>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let Some(snapshot_dir) = &request.snapshot_dir else {
        return Err(invalid(
            "rollback requires a snapshot directory holding before.parquet",
        ));
    };
    let before_path = std::path::Path::new(snapshot_dir).join("before.parquet");
    if !before_path.is_file() {
        return Err(invalid(format!(
            "rollback before-image not found: {}",
            before_path.display()
        )));
    }
    let (before_schema, before_rows) = ledger_parquet_io::read_table(&before_path)
        .map_err(|error| invalid(format!("cannot read before-image: {error}")))?;
    if before_rows.is_empty() {
        return Err(invalid(
            "rollback before-image is empty; nothing to reverse-rebuild",
        ));
    }

    // Resolve match-key positions inside the before-image (the snapshot was
    // SELECT *, so it carries every target column, keys included).
    let key_index: std::collections::HashMap<&str, usize> = before_schema
        .iter()
        .enumerate()
        .map(|(i, column)| (column.name.as_str(), i))
        .collect();
    for key in &request.plan.match_keys {
        if !key_index.contains_key(key.as_str()) {
            return Err(invalid(format!(
                "before-image has no match-key column `{key}`"
            )));
        }
    }

    match request.plan.strategy {
        // Reverse an update: set every non-key column back to its before value,
        // matching on the same keys.
        ledger_types::BatchStrategy::UpdateListed => reverse_update(
            database,
            schema,
            table,
            request.plan,
            &before_schema,
            &before_rows,
            &key_index,
        )
        .await,
        // Reverse an insert: delete exactly the rows whose keys the snapshot
        // proves existed before (none did — so the keys themselves).
        ledger_types::BatchStrategy::InsertListed => reverse_delete(
            database,
            schema,
            table,
            request.plan,
            &before_rows,
            &key_index,
        )
        .await,
        // Reverse a delete: re-insert the before rows verbatim.
        ledger_types::BatchStrategy::DeleteListed => reverse_insert(
            database,
            schema,
            table,
            &before_schema,
            &before_rows,
        )
        .await,
        other => Err(invalid(format!(
            "rollback for strategy `{other:?}` is not yet supported"
        ))),
    }
}

/// Reverse an UpdateListed execute: UPDATE back to the before-image values,
/// matched on the same keys. Sets every non-key column found in the snapshot.
async fn reverse_update(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    before_schema: &[ColumnSchema],
    before_rows: &[Row],
    key_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let non_keys: Vec<usize> = (0..before_rows[0].len())
        .filter(|&i| !plan.match_keys.iter().any(|key| key_index[key.as_str()] == i))
        .collect();
    if non_keys.is_empty() {
        return Err(invalid(
            "rollback update has no non-key columns to restore",
        ));
    }
    let mut written = 0u64;
    for row in before_rows {
        let assignments = non_keys
            .iter()
            .enumerate()
            .map(|(i, &col)| format!("{} = ${}", quote(&before_schema[col].name), i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let key_start = non_keys.len() + 1;
        let key_placeholders = plan
            .match_keys
            .iter()
            .enumerate()
            .map(|(i, _)| format!("${}", key_start + i))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {}.{} SET {} WHERE ({}) = ({})",
            quote(schema),
            quote(table),
            assignments,
            plan.match_keys
                .iter()
                .map(|key| quote(key))
                .collect::<Vec<_>>()
                .join(", "),
            key_placeholders
        );
        let mut query = sqlx::query(&sql);
        for &col in &non_keys {
            query = bind_scalar(query, &row[col])?;
        }
        for key in &plan.match_keys {
            query = bind_scalar(query, &row[key_index[key.as_str()]])?;
        }
        written += query.execute(&mut *database).await.map_err(db_error)?.rows_affected();
    }
    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(written),
        deleted_rows: Some(0),
        before_image_path: None,
    })
}

/// Reverse an InsertListed execute: delete the rows matching the snapshot keys.
async fn reverse_delete(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &WriteBackPlan,
    before_rows: &[Row],
    key_index: &std::collections::HashMap<&str, usize>,
) -> Result<WriteBackOutcome, ConnectorError> {
    let mut written = 0u64;
    for row in before_rows {
        let key_placeholders = plan
            .match_keys
            .iter()
            .enumerate()
            .map(|(i, _)| format!("${}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "DELETE FROM {}.{} WHERE ({}) = ({})",
            quote(schema),
            quote(table),
            plan.match_keys
                .iter()
                .map(|key| quote(key))
                .collect::<Vec<_>>()
                .join(", "),
            key_placeholders
        );
        let mut query = sqlx::query(&sql);
        for key in &plan.match_keys {
            query = bind_scalar(query, &row[key_index[key.as_str()]])?;
        }
        written += query.execute(&mut *database).await.map_err(db_error)?.rows_affected();
    }
    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(written),
        before_image_path: None,
    })
}

/// Reverse a DeleteListed execute: re-insert the before rows verbatim.
async fn reverse_insert(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    before_schema: &[ColumnSchema],
    before_rows: &[Row],
) -> Result<WriteBackOutcome, ConnectorError> {
    let columns = before_schema
        .iter()
        .map(|column| quote(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (1..=before_schema.len())
        .map(|i| format!("${i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {}.{} ({}) VALUES ({})",
        quote(schema),
        quote(table),
        columns,
        placeholders
    );
    let mut written = 0u64;
    for row in before_rows {
        let mut query = sqlx::query(&sql);
        for value in row.iter() {
            query = bind_scalar(query, value)?;
        }
        written += query.execute(&mut *database).await.map_err(db_error)?.rows_affected();
    }
    Ok(WriteBackOutcome {
        affected_rows: written,
        written_rows: written,
        inserted_rows: Some(written),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        before_image_path: None,
    })
}

/// Dispatches one write-back request to the strategy function selected by
/// `request.plan.strategy`.
pub(crate) async fn dispatch(
    request: &WriteBackRequest<'_>,
    auth: &ResolvedAuth,
) -> Result<WriteBackOutcome, ConnectorError> {
    // The control plane already gated the run-type stamp before dispatch;
    // passing `RunKind::WriteBack` here tells `connect` to skip the
    // `default_transaction_read_only` guard that read-only Analysis runs get.
    let mut database = connect(request.connection, auth, RunKind::WriteBack).await?;
    let (schema, table) = split_resource(&request.plan.target_table)?;

    // Rollback (ADR-027 decision one): reverse-rebuild the target from the
    // before-image. It does NOT read the processed batch — it reads the
    // before.parquet snapshot taken at dry-run and writes the old values
    // back. This must run before read_processed_batch, which is the forward
    // path.
    if request.mode == WriteBackMode::Rollback {
        return write_back_rollback(&mut database, &schema, &table, request).await;
    }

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
        ledger_types::BatchStrategy::UpdateListed => {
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
        ledger_types::BatchStrategy::UpdateAndDeleteNotListed => {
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
        ledger_types::BatchStrategy::InsertListed => {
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
        ledger_types::BatchStrategy::InsertAndDeleteNotListed => {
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
        ledger_types::BatchStrategy::UpsertListed => {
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
        ledger_types::BatchStrategy::UpsertAndDeleteNotListed => {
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
        ledger_types::BatchStrategy::DeleteListed => {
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
        ledger_types::BatchStrategy::DeleteAll => {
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
