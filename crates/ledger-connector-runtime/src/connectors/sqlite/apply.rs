//! Write-back strategies for SQLite (ADR-019).
//!
//! Only `UpdateListed` and `InsertListed` are implemented; the composite and
//! delete strategies return `InvalidRequest` stubs (PostgreSQL is the primary
//! dialect; SQLite targets are typically small local workspaces).
//!
//! This file mirrors the postgres write-back module's function naming so the
//! dispatch match arm reads the same on both dialects.

use futures_util::TryStreamExt;

use ledger_connector_protocol::{ConnectorError, ErrorCode, ApplyMode};
use ledger_parquet_io::{record_batch, BatchSink, Row};
use ledger_types::{ActivityKind, ColumnSchema, ScalarValue};
use sqlx::sqlite::SqliteConnection;
use sqlx::{Acquire, Row as SqlRow};

use crate::connector::{
    batch_failure, read_processed_batch, ResolvedAuth, RowStream, ApplyOutcome,
    ApplyRequest,
};

use super::connect::connect;
use super::encode::{db_error, decode, invalid, quote, schema_of_row};

/// Dispatches one write-back request to the strategy function selected by
/// `request.plan.strategy`.
pub(crate) async fn dispatch(
    request: &ApplyRequest<'_>,
    auth: &ResolvedAuth,
) -> Result<ApplyOutcome, ConnectorError> {
    // The control plane already gated the activity-kind stamp before dispatch;
    // passing `ActivityKind::Apply` here tells `connect` to skip the
    // `.read_only(true)` guard that read-only Analysis runs get.
    let mut database = connect(request.connection, auth, ActivityKind::Apply).await?;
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
        ledger_types::WriteStrategy::UpdateListed => {
            apply_update_listed(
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
        ledger_types::WriteStrategy::UpdateAndDeleteNotListed => Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "updateAndDeleteNotListed is not yet implemented for sqlite",
        )),
        ledger_types::WriteStrategy::InsertListed => {
            apply_insert_listed(
                &mut database,
                request.plan,
                request.mode,
                &rows,
                &source_index,
            )
            .await
        }
        ledger_types::WriteStrategy::InsertAndDeleteNotListed => Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "insertAndDeleteNotListed is not yet implemented for sqlite",
        )),
        ledger_types::WriteStrategy::UpsertListed => Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "upsertListed is not yet implemented for sqlite",
        )),
        ledger_types::WriteStrategy::UpsertAndDeleteNotListed => Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "upsertAndDeleteNotListed is not yet implemented for sqlite",
        )),
        ledger_types::WriteStrategy::DeleteListed | ledger_types::WriteStrategy::DeleteAll => {
            Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                "delete strategy is not yet implemented for sqlite",
            ))
        }
    }
}

/// Counts rows the plan would touch and, on dry-run of `Update`, captures the
/// before-image.
async fn count_and_snapshot(
    database: &mut SqliteConnection,
    plan: &ledger_types::ApplyPlan,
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
        // Snapshot the matching rows to a content-addressed parquet (ADR-028
        // decision four): write to a temp file first, then move to
        // `.ledger/snapshots/<sha256前12位>.parquet`. If a snapshot with the
        // same content already exists, discard the temp file.
        let temp_path = std::env::temp_dir().join(format!(
            "ledger-snapshot-{}-{}.parquet",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let snapshot_sql =
            format!("SELECT * FROM {target} WHERE ({quoted_keys}) IN ({placeholders})");
        let mut snapshot_query = sqlx::query(&snapshot_sql);
        for row in rows {
            for &index in &key_columns {
                snapshot_query = bind_scalar(snapshot_query, &row[index])?;
            }
        }
        let mut db_rows = snapshot_query.fetch(&mut *database);
        let mut columns: Option<Vec<ColumnSchema>> = None;
        let mut stream: Option<RowStream> = None;
        let mut sink = BatchSink::create_with_max_rows(
            &temp_path,
            // Placeholder schema; overwritten on first row.
            &[ColumnSchema {
                name: String::from("placeholder"),
                logical_type: ledger_types::LogicalType::String,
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
                std::fs::remove_file(&temp_path).ok();
                sink = BatchSink::create_with_max_rows(&temp_path, &declared, Some(10_000))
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

        // Compute sha256 and move into content-addressed path.
        let bytes = std::fs::read(&temp_path).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot read snapshot temp file: {error}"),
            )
        })?;
        if bytes.is_empty() {
            let _ = std::fs::remove_file(&temp_path);
            None
        } else {
            let hash = ledger_types::sha256_hex(&bytes);
            let hash_prefix = &hash[..12];
            let snapshot_root = std::path::Path::new(dir);
            let target_path = snapshot_root.join(format!("{hash_prefix}.parquet"));
            if target_path.exists() {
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
            Some(target_path.to_string_lossy().to_string())
        }
    } else {
        None
    };

    Ok((count.max(0) as u64, before_image_path))
}

/// `UpdateListed` semantics (ADR-019 semantics A).
async fn apply_update_listed(
    database: &mut SqliteConnection,
    plan: &ledger_types::ApplyPlan,
    mode: ApplyMode,
    snapshot_dir: Option<&str>,
    _schema: &[ColumnSchema],
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<ApplyOutcome, ConnectorError> {
    let (affected, before_image_path) =
        count_and_snapshot(database, plan, snapshot_dir, rows, source_index).await?;

    if mode == ApplyMode::DryRun {
        return Ok(ApplyOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(affected),
            deleted_rows: Some(0),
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

    Ok(ApplyOutcome {
        affected_rows: affected,
        written_rows: written,
        inserted_rows: Some(0),
        updated_rows: Some(written),
        deleted_rows: Some(0),
        before_image_path,
    })
}

/// `InsertListed` semantics (ADR-019 semantics B).
async fn apply_insert_listed(
    database: &mut SqliteConnection,
    plan: &ledger_types::ApplyPlan,
    mode: ApplyMode,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<ApplyOutcome, ConnectorError> {
    // For Insert the "affected" count is the number of rows we would append,
    // i.e. the batch size itself — there is nothing to pre-count on the target.
    let affected = rows.len() as u64;

    if mode == ApplyMode::DryRun {
        return Ok(ApplyOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(affected),
            updated_rows: Some(0),
            deleted_rows: Some(0),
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

    Ok(ApplyOutcome {
        affected_rows: affected,
        written_rows: written,
        inserted_rows: Some(written),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        before_image_path: None,
    })
}

/// Binds one optional scalar value to a prepared statement.
///
/// This is the write-back path: values already carry their ADR-015 logical
/// type, so no JSON round-trip is needed. For the ad-hoc query path that
/// receives raw [`serde_json::Value`] parameters, see
/// [`super::query::bind_param`].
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
