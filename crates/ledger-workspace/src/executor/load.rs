use std::collections::HashMap;
use std::path::Path;

use ledger_connector_client::ConnectorClient;
use ledger_error_codes::ErrorCode;
use ledger_types::{DeliverPlan, LoadNodeConfig, RowImpact};

use crate::error::{workspace_error, WorkspaceError};

use super::runtime::{resolve_load_input, NodeRuntime};

/// Load node execution — delivers one sink's input parquet to its target
/// connection.
///
/// Reuses the shared write-back path, so a sink gets exactly the same
/// guarantees as the direct path: second gate before writing, post-execution
/// reconciliation, and a stamped `task_run_deliverable` row.
///
/// Only an `approved` sink is written: the plan and row impact are the ones the
/// user approved for *this* node, never a run-wide value. A `completed` sink is
/// skipped, so resuming a partially written run never writes a sink twice.
pub(super) async fn execute_load(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    config: &LoadNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
    task_run_id: &str,
) -> Result<(), WorkspaceError> {
    let rows_dir = resolve_load_input(project_dir, &config.input, registry)?;
    let row = read_sink(project_dir, task_run_id, &config.id)?.ok_or_else(|| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` has no deliverable record; preview the run first",
                config.id
            ),
        )
    })?;
    if row.status == ledger_db::DELIVERABLE_COMPLETED {
        return Ok(());
    }
    if row.status != ledger_db::DELIVERABLE_APPROVED {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` is `{}`; every sink must be approved before executing",
                config.id, row.status
            ),
        ));
    }

    let plan: DeliverPlan = serde_json::from_value(row.plan.clone()).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("decode plan for load node `{}`: {e}", config.id),
        )
    })?;
    let approved: RowImpact = match row.approved_row_impact.clone() {
        Some(value) => serde_json::from_value(value).map_err(|e| {
            workspace_error(
                ErrorCode::Internal,
                format!(
                    "decode approved row impact for load node `{}`: {e}",
                    config.id
                ),
            )
        })?,
        None => crate::dag::preview_write_back(client, project_dir, &plan, &rows_dir).await?,
    };
    mark_sink_running(project_dir, task_run_id, &config.id)?;

    // An edited plan must ride both the second gate and the write, otherwise
    // the gate re-measures with another plan and reports false drift.
    let result = match crate::dag::execute_write_back(
        client,
        project_dir,
        &plan,
        &rows_dir,
        &approved,
        task_run_id,
        &config.id,
    )
    .await
    {
        Ok(crate::deliver::SecondGateOutcome::Executed { .. }) => Ok(()),
        Ok(crate::deliver::SecondGateOutcome::Blocked {
            approved,
            rerun,
            drifted_fields,
        }) => Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` blocked by the second gate: approved {} rows, re-measured {} rows (drifted: {})",
                config.id,
                approved.affected_rows,
                rerun.affected_rows,
                drifted_fields.join(", ")
            ),
        )),
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        mark_sink_failed(project_dir, task_run_id, &config.id, &err.to_string());
    }
    result
}

/// Reads one sink's deliverable row.
fn read_sink(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
) -> Result<Option<ledger_db::DeliverableRow>, WorkspaceError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let node_id_owned = node_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_deliverable(&pool, &task_run_id, &node_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Moves a sink to `running` right before its write.
fn mark_sink_running(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
) -> Result<(), WorkspaceError> {
    set_sink_status(
        project_dir,
        task_run_id,
        node_id,
        ledger_db::DELIVERABLE_RUNNING,
        None,
    )
}

/// Records a sink's write failure; the run's status is aggregated separately.
fn mark_sink_failed(project_dir: &Path, task_run_id: &str, node_id: &str, message: &str) {
    let _ = set_sink_status(
        project_dir,
        task_run_id,
        node_id,
        ledger_db::DELIVERABLE_FAILED,
        Some(message),
    );
}

fn set_sink_status(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
    status: &'static str,
    error_code: Option<&str>,
) -> Result<(), WorkspaceError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let node_id_owned = node_id.to_string();
    let error_code_owned = error_code.map(str::to_string);
    let finished_at = matches!(status, ledger_db::DELIVERABLE_FAILED).then(crate::store::now);
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id_owned.clone();
        let error_code = error_code_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::mark_deliverable_status(
                &pool,
                &task_run_id,
                &node_id,
                status,
                error_code.as_deref(),
                finished_at.as_deref(),
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}
