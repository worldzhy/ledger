use ledger_types::{DagState, TaskGraph};

use super::deliverables::list_deliverable_rows;
use super::store::get_task_run_row;
use crate::error::AppError;

/// Stamps `completed` once every node of the graph has run.
///
/// A graph ending in a load node is already governed by its sinks; an
/// extract/transform-only graph — and a stepwise run that just executed its
/// last node — has nothing else to do it, so the run would otherwise stay
/// `running` forever.
fn complete_when_graph_finished(
    project_dir: &std::path::Path,
    task_run_id: &str,
    graph: &TaskGraph,
) -> Result<(), AppError> {
    let Some(value) = get_task_run_row(project_dir, task_run_id)?.and_then(|row| row.dag_state)
    else {
        return Ok(());
    };
    let Ok(state) = serde_json::from_value::<DagState>(value) else {
        return Ok(());
    };
    if state.completed_nodes.len() < graph.nodes.len() {
        return Ok(());
    }

    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let finished_at = ledger_workspace::store::now();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                "completed",
                Some(&finished_at),
                None,
                None,
                None,
                None,
                None,
                None,
            )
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

/// Folds the run's status from its sinks.
///
/// A deliverable run is the whole graph, so its status is the aggregate of the
/// independent sink rows: `failed` when any sink failed, `completed` when every
/// sink completed, `running` while one is writing, otherwise awaiting
/// confirmation. `failure` carries an executor error (a producer node failed,
/// so no sink could even be measured) and wins over the aggregate.
///
/// A graph with no sink (extract/transform only) keeps the old rule: completed
/// once every node ran.
pub(super) fn settle_run_status(
    project_dir: &std::path::Path,
    task_run_id: &str,
    graph: Option<&TaskGraph>,
    failure: Option<String>,
) -> Result<(), AppError> {
    let sinks = list_deliverable_rows(project_dir, task_run_id)?;
    if sinks.is_empty() {
        return match graph {
            Some(graph) => complete_when_graph_finished(project_dir, task_run_id, graph),
            None => Ok(()),
        };
    }

    let (status, error_code, written_rows) = match failure {
        Some(message) => ("failed", Some(message), None),
        None if sinks
            .iter()
            .any(|sink| sink.status == ledger_db::DELIVERABLE_FAILED) =>
        {
            (
                "failed",
                sinks
                    .iter()
                    .find(|sink| sink.status == ledger_db::DELIVERABLE_FAILED)
                    .and_then(|sink| sink.error_code.clone()),
                None,
            )
        }
        None if sinks
            .iter()
            .all(|sink| sink.status == ledger_db::DELIVERABLE_COMPLETED) =>
        {
            (
                "completed",
                None,
                Some(
                    sinks
                        .iter()
                        .filter_map(|sink| sink.written_rows)
                        .sum::<i64>(),
                ),
            )
        }
        None if sinks
            .iter()
            .any(|sink| sink.status == ledger_db::DELIVERABLE_RUNNING) =>
        {
            ("running", None, None)
        }
        None if sinks
            .iter()
            .all(|sink| sink.status == ledger_db::DELIVERABLE_CANCELLED) =>
        {
            ("cancelled", None, None)
        }
        None => ("awaiting_confirmation", None, None),
    };

    let finished_at =
        matches!(status, "completed" | "failed" | "cancelled").then(ledger_workspace::store::now);
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        let error_code = error_code.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                status,
                finished_at.as_deref(),
                error_code.as_deref(),
                None,
                None,
                None,
                written_rows,
                None,
            )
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
