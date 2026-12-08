use super::store::fail_task_run;
use crate::error::AppError;

/// Every sink row of one run.
pub(super) fn list_deliverable_rows(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<Vec<ledger_db::DeliverableRow>, AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_deliverables(&pool, &task_run_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Refuses to execute while any sink still waits for its approval.
pub(super) fn require_sinks_ready(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<(), AppError> {
    let pending: Vec<String> = list_deliverable_rows(project_dir, task_run_id)?
        .into_iter()
        .filter(|sink| {
            sink.status != ledger_db::DELIVERABLE_APPROVED
                && sink.status != ledger_db::DELIVERABLE_COMPLETED
        })
        .map(|sink| format!("{} ({})", sink.node_id, sink.status))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    Err(AppError::from(ledger_workspace::error::workspace_error(
        ledger_workspace::error::ErrorCode::InvalidRequest,
        format!(
            "these sinks are not ready to execute: {}",
            pending.join(", ")
        ),
    )))
}

/// Approves every sink a fresh measurement produced.
///
/// An unattended start has no user to confirm each card, so the measurement it
/// just took becomes the approval basis. A sink whose dry run failed aborts the
/// run before anything is written, and the task stays deliverable so the user
/// can fix the sink and retry.
pub(super) fn approve_measured_sinks(
    project_dir: &std::path::Path,
    task_run_id: &str,
    sinks: &[ledger_workspace::executor::PreviewSink],
) -> Result<(), AppError> {
    let failed: Vec<&str> = sinks
        .iter()
        .filter(|sink| sink.error.is_some())
        .map(|sink| sink.node_id.as_str())
        .collect();
    if !failed.is_empty() {
        let message = format!("preview failed for load node(s): {}", failed.join(", "));
        fail_task_run(project_dir, task_run_id, message.clone());
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            message,
        )));
    }

    let mut approvals = Vec::with_capacity(sinks.len());
    for sink in sinks {
        let Some(impact) = sink.impact.as_ref() else {
            continue;
        };
        let plan = serde_json::to_value(&sink.plan).map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("encode plan for `{}`: {e}", sink.node_id),
            ))
        })?;
        let impact = serde_json::to_value(impact).map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("encode row impact for `{}`: {e}", sink.node_id),
            ))
        })?;
        approvals.push((sink.node_id.clone(), plan, impact));
    }

    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            for (node_id, plan, impact) in approvals {
                ledger_db::approve_deliverable(&pool, &task_run_id, &node_id, &plan, &impact)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            }
            Ok(())
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Cancels every sink that has not finished; completed sinks keep their result.
pub(super) fn cancel_sinks(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<(), AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let finished_at = ledger_workspace::store::now();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::cancel_pending_deliverables(&pool, &task_run_id, &finished_at)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}
