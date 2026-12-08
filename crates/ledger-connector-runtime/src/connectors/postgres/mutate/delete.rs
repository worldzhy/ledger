use ledger_connector_protocol::{ConnectorError, DeliverMode};
use ledger_parquet_io::Row;
use ledger_types::DeliverPlan;
use sqlx::postgres::PgConnection;
use sqlx::{Acquire, Row as SqlRow};

use crate::connector::DeliverOutcome;

use super::super::encode::{db_error, quote};
use super::{bind_scalar, placeholders, snapshot_pg_rows};

/// Counts or deletes target rows whose match key is NOT listed in the batch.
/// Used by composite strategies to keep the target synchronized to the batch.
///
/// Returns the number of rows not listed in the batch found (or deleted when
/// `execute` is true).
pub(super) async fn delete_rows_not_listed(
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

/// DeleteListed: remove target rows matched by the batch's match keys;
/// other rows in the table are untouched.
#[allow(clippy::too_many_arguments)]
pub(super) async fn delete_listed(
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
pub(super) async fn delete_all(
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
