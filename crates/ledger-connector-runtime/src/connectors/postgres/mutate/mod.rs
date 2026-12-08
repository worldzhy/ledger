//! Mutate strategies against a PostgreSQL target.
//!
//! One function per [`WriteStrategy`](ledger_types::WriteStrategy) enum value.
//! Composite strategies (`*AndDeleteNotListed`) reuse their base function and
//! then call [`delete::delete_rows_not_listed`] to remove target rows the batch did
//! not list.
//!
//! Every destructive strategy snapshots the matching target rows to a
//! content-addressed parquet (when `should_backup` is true) so a failed
//! execute can be restored (ADR-019 decision two, ADR-028 decision four).

mod delete;
mod listed;
mod sync;

use delete::{delete_all, delete_listed};
use listed::{insert_listed, update_listed, upsert_listed};
use sync::{
    insert_and_delete_not_listed, update_and_delete_not_listed, upsert_and_delete_not_listed,
};

use futures_util::TryStreamExt;
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_parquet_io::{record_batch, BatchSink};
use ledger_types::{ActivityKind, ColumnSchema, ScalarValue};
use sqlx::postgres::PgConnection;

use crate::connector::{
    batch_failure, read_processed_batch, DeliverOutcome, DeliverRequest, ResolvedAuth, RowStream,
};

use super::connect::connect;
use super::encode::{db_error, decode, invalid, schema_of_row, split_resource};

/// Streams the matching target rows into a content-addressed snapshot parquet
/// (ADR-028 decision four). The file is first written to a temporary location,
/// then the sha256 of its bytes is computed and it is moved to
/// `<backup_dir>/<full sha256>.parquet`. If a snapshot with the same content
/// already exists, the temporary file is discarded.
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
    let target_path = snapshot_root.join(format!("{hash}.parquet"));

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
    // `default_transaction_read_only` guard that read-only Read runs get.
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
                request.backup_dir.map(std::path::Path::new),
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
                request.backup_dir.map(std::path::Path::new),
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
                request.backup_dir.map(std::path::Path::new),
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
                request.backup_dir.map(std::path::Path::new),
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
                request.backup_dir.map(std::path::Path::new),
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
                request.backup_dir.map(std::path::Path::new),
            )
            .await
        }
    }
}
