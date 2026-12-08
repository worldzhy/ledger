use ledger_connector_protocol::{ConnectorError, DeliverMode};
use ledger_parquet_io::Row;
use ledger_types::DeliverPlan;
use sqlx::postgres::PgConnection;
use sqlx::{Acquire, Row as SqlRow};

use crate::connector::DeliverOutcome;

use super::super::encode::{db_error, quote};
use super::{bind_scalar, placeholders, snapshot_pg_rows};

/// `UpdateListed` semantics (ADR-019 semantics A).
#[allow(clippy::too_many_arguments)]
pub(super) async fn update_listed(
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
pub(super) async fn insert_listed(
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
pub(super) async fn upsert_listed(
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
