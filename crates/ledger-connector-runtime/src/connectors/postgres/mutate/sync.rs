use ledger_connector_protocol::{ConnectorError, DeliverMode};
use ledger_parquet_io::Row;
use ledger_types::DeliverPlan;
use sqlx::postgres::PgConnection;

use crate::connector::DeliverOutcome;

use super::delete::delete_rows_not_listed;
use super::listed::{insert_listed, update_listed, upsert_listed};

/// Composite: update matched rows, then delete target rows not listed in the batch.
#[allow(clippy::too_many_arguments)]
pub(super) async fn update_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    backup_dir: Option<&std::path::Path>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let base = update_listed(
        database,
        schema,
        table,
        plan,
        mode,
        backup_dir,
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
pub(super) async fn insert_and_delete_not_listed(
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
pub(super) async fn upsert_and_delete_not_listed(
    database: &mut PgConnection,
    schema: &str,
    table: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    backup_dir: Option<&std::path::Path>,
    rows: &[Row],
    source_index: &std::collections::HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let base = upsert_listed(
        database,
        schema,
        table,
        plan,
        mode,
        backup_dir,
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
