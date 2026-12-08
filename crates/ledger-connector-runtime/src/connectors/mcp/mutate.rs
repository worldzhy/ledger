use std::collections::HashMap;

use ledger_connector_protocol::{ConnectorError, DeliverMode, ErrorCode};
use ledger_parquet_io::{record_batch, BatchSink, Row};
use ledger_types::{DeliverPlan, WriteStrategy};

use super::{
    error::invalid,
    rows::{convert, infer_columns, rows_of},
    session::SqlSession,
    sql,
};
use crate::connector::{batch_failure, DeliverOutcome};

/// Runs one plan through the SQL tool, mirroring the PostgreSQL strategies:
/// the same dry-run measurement, the same outcome shape.
#[allow(clippy::too_many_arguments)]
pub(super) async fn dispatch(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    match plan.strategy {
        WriteStrategy::UpdateListed => {
            update_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await
        }
        WriteStrategy::UpdateAndDeleteNotListed => {
            let base = update_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::InsertListed => {
            insert_listed(session, target, plan, mode, rows, source_index).await
        }
        WriteStrategy::InsertAndDeleteNotListed => {
            let base = insert_listed(session, target, plan, mode, rows, source_index).await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::UpsertListed => {
            upsert_listed(session, target, plan, mode, rows, source_index).await
        }
        WriteStrategy::UpsertAndDeleteNotListed => {
            let base = upsert_listed(session, target, plan, mode, rows, source_index).await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::DeleteListed => {
            delete_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await
        }
        WriteStrategy::DeleteAll => delete_all(session, target, mode, should_backup).await,
    }
}

/// Folds the "not listed" deletion count into the base strategy's outcome.
fn merge_outcome(base: DeliverOutcome, deleted: u64) -> DeliverOutcome {
    DeliverOutcome {
        affected_rows: base.affected_rows + deleted,
        written_rows: base.written_rows + deleted,
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|count| count + deleted),
        backup_id: base.backup_id,
    }
}

/// `UpdateListed`: measure the matched target rows, then update each batch row.
async fn update_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = if rows.is_empty() {
        0
    } else {
        session
            .count(&sql::listed_count(target, plan, rows, source_index)?)
            .await?
    };

    let backup_id = if should_backup && !rows.is_empty() {
        capture_snapshot(
            session,
            sql::snapshot_listed(target, plan, rows, source_index)?,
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

    for row in rows {
        session
            .run(&sql::update_statement(target, plan, row, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(affected),
        deleted_rows: Some(0),
        backup_id,
    })
}

/// `InsertListed`: insert every batch row.
async fn insert_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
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
    for row in rows {
        session
            .run(&sql::insert_statement(target, plan, row, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(affected),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// `UpsertListed`: `MERGE` every batch row, splitting insert from update by
/// measuring the matched key count before and after (ADR-022).
async fn upsert_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let batch_size = rows.len() as u64;
    let count_statement = if rows.is_empty() {
        None
    } else {
        Some(sql::listed_count(target, plan, rows, source_index)?)
    };

    let before = match &count_statement {
        Some(statement) => session.count(statement).await?,
        None => 0,
    };

    if mode == DeliverMode::DryRun {
        let inserted = batch_size.saturating_sub(before);
        return Ok(DeliverOutcome {
            affected_rows: batch_size,
            written_rows: 0,
            inserted_rows: Some(inserted),
            updated_rows: Some(before),
            deleted_rows: Some(0),
            backup_id: None,
        });
    }

    for row in rows {
        session
            .run(&sql::upsert_statement(target, plan, row, source_index)?)
            .await?;
    }

    let after = match &count_statement {
        Some(statement) => session.count(statement).await?,
        None => 0,
    };
    let inserted = after.saturating_sub(before);
    Ok(DeliverOutcome {
        affected_rows: batch_size,
        written_rows: batch_size,
        inserted_rows: Some(inserted),
        updated_rows: Some(batch_size.saturating_sub(inserted)),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// `DeleteListed`: delete the target rows the batch lists.
async fn delete_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = if rows.is_empty() {
        0
    } else {
        session
            .count(&sql::listed_count(target, plan, rows, source_index)?)
            .await?
    };

    let backup_id = if should_backup && !rows.is_empty() {
        capture_snapshot(
            session,
            sql::snapshot_listed(target, plan, rows, source_index)?,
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

    if !rows.is_empty() {
        session
            .run(&sql::delete_listed(target, plan, rows, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(affected),
        backup_id,
    })
}

/// `DeleteAll`: clear the target table; the batch is not read for values.
async fn delete_all(
    session: &mut SqlSession<'_>,
    target: &str,
    mode: DeliverMode,
    should_backup: bool,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = session.count(&sql::table_count(target)).await?;

    let backup_id = if should_backup {
        capture_snapshot(session, sql::snapshot_all(target)).await?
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

    session.run(&sql::delete_all(target)).await?;
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(affected),
        backup_id,
    })
}

/// Deletes (or measures) the target rows the batch does not list.
async fn delete_rows_not_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    execute: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<u64, ConnectorError> {
    // An empty batch lists nothing, so every target row is "not listed".
    let count = if rows.is_empty() {
        session.count(&sql::table_count(target)).await?
    } else {
        session
            .count(&sql::not_listed_count(target, plan, rows, source_index)?)
            .await?
    };
    if !execute {
        return Ok(count);
    }
    if rows.is_empty() {
        session.run(&sql::delete_all(target)).await?;
    } else {
        session
            .run(&sql::delete_not_listed(target, plan, rows, source_index)?)
            .await?;
    }
    Ok(count)
}

/// Streams the matching target rows into a content-addressed snapshot parquet
/// under `.ledger/parquet` (ADR-028 decision four), so a failed execute can be
/// restored. Returns `None` when there is nothing to snapshot.
async fn capture_snapshot(
    session: &mut SqlSession<'_>,
    statement: String,
) -> Result<Option<String>, ConnectorError> {
    let outcome = session.run(&statement).await?;
    let Some(rows) = rows_of(&outcome) else {
        return Ok(None);
    };
    if rows.is_empty() {
        return Ok(None);
    }
    let columns = infer_columns(&outcome, &rows)?;
    let mut converted: Vec<Row> = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.len() != columns.len() {
            return Err(invalid(
                "the MCP snapshot returned a row whose width differs from its columns",
            ));
        }
        let mut values = Vec::with_capacity(columns.len());
        for (index, column) in columns.iter().enumerate() {
            values.push(convert(&row[index], column)?);
        }
        converted.push(values);
    }

    // Write to a temp file first, then move it to its content-addressed path.
    let temp_path = std::env::temp_dir().join(format!(
        "ledger-mcp-snapshot-{}-{}.parquet",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let mut sink = BatchSink::create(&temp_path, &columns).map_err(batch_failure)?;
    let batch = record_batch(&columns, &converted).map_err(batch_failure)?;
    sink.write(&batch).map_err(batch_failure)?;
    sink.finish().map_err(batch_failure)?;

    let bytes = std::fs::read(&temp_path).map_err(|error| {
        ConnectorError::new(
            ErrorCode::Internal,
            format!("cannot read the snapshot temp file: {error}"),
        )
    })?;
    if bytes.is_empty() {
        let _ = std::fs::remove_file(&temp_path);
        return Ok(None);
    }
    let root = std::path::Path::new(".ledger/parquet");
    let target = root.join(format!(
        "{}.parquet",
        &ledger_types::sha256_hex(&bytes)[..12]
    ));
    if target.exists() {
        let _ = std::fs::remove_file(&temp_path);
    } else {
        std::fs::create_dir_all(root).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create the snapshot directory: {error}"),
            )
        })?;
        std::fs::rename(&temp_path, &target).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot move the snapshot into place: {error}"),
            )
        })?;
    }
    Ok(Some(target.to_string_lossy().to_string()))
}
