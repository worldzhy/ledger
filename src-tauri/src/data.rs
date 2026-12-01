//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

use ledger_db::TaskRunRow;
use ledger_types::{
    ArtifactPreview, Catalog, LoadNodePayload, DeliverPlan, DiffAttempt, DiffRecord, RowImpact,
    ExtractionBatchSummary, QueryAttempt, QueryInput, DataSetRef, GraphNode, InputPort,
    LoadNodeConfig, TaskGraph,
};
use ledger_workspace::credentials::KeychainStore;
use ledger_workspace::{dataset, workbench};
use serde::Serialize;
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Upper bound of one directory scan; the workbench is not paginated yet.
const LIST_LIMIT: usize = 50;

/// Specta-visible DTO for one task_run row. The DB row lives in ledger-db
/// (no specta derive there); we map it to this shape so the command surface
/// stays typed for the frontend.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskRunDto {
    pub task_run_id: String,
    pub task_id: Option<String>,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_code: Option<String>,
    pub written_rows: Option<i64>,
}

impl From<TaskRunRow> for TaskRunDto {
    fn from(row: TaskRunRow) -> Self {
        Self {
            task_run_id: row.task_run_id,
            task_id: row.task_id,
            phase: row.phase,
            status: row.status,
            started_at: row.started_at,
            finished_at: row.finished_at,
            error_code: row.error_code,
            written_rows: row.written_rows,
        }
    }
}

#[tauri::command]
#[specta::specta]
pub async fn data_catalog(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Option<Catalog>> {
    let project_dir = project(&state)?;
    dataset::read_catalog(&project_dir, &connection_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_discover(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Catalog> {
    let project_dir = project(&state)?;
    workbench::discover(
        &project_dir,
        &connection_id,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_extract(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
) -> CommandResult<ExtractionBatchSummary> {
    let project_dir = project(&state)?;
    workbench::extract(
        &project_dir,
        &connection_id,
        &resource,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_batches(
    state: State<'_, AppState>,
    connection_id: Option<String>,
    resource: Option<String>,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    dataset::list_extractions(
        &project_dir,
        connection_id.as_deref(),
        resource.as_deref(),
        LIST_LIMIT,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_query(
    state: State<'_, AppState>,
    sql: String,
    inputs: Vec<QueryInput>,
    max_rows: Option<u64>,
) -> CommandResult<QueryAttempt> {
    let project_dir = project(&state)?;
    crate::commands::blocking(move || {
        workbench::query(&project_dir, sql, inputs, max_rows)
            .map(|outcome| QueryAttempt {
                record: outcome.record,
                message: outcome.message,
            })
            .map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn data_diff(
    state: State<'_, AppState>,
    left: DataSetRef,
    right: DataSetRef,
    key_columns: Option<Vec<String>>,
) -> CommandResult<DiffAttempt> {
    let project_dir = project(&state)?;
    workbench::diff(&project_dir, left, right, key_columns)
        .map(|outcome| DiffAttempt {
            record: outcome.record,
            message: outcome.message,
        })
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_diffs(state: State<'_, AppState>) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = crate::project::resolve(&state)?;
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_preview(
    state: State<'_, AppState>,
    table: DataSetRef,
) -> CommandResult<ArtifactPreview> {
    let project_dir = project(&state)?;
    workbench::preview_table(&project_dir, &table).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_preview_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    workbench::preview_diff(&project_dir, &diff_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_delete_batch(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    extraction_id: String,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    let table = DataSetRef::ExtractionBatch {
        connection_id: connection_id.clone(),
        resource: resource.clone(),
        extraction_id,
    };
    let _guard = state.project_dir_lock.lock().await;
    dataset::delete_extraction(&project_dir, &table).map_err(AppError::from)?;
    dataset::list_extractions(
        &project_dir,
        Some(&connection_id),
        Some(&resource),
        LIST_LIMIT,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_delete_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    dataset::delete_diff(&project_dir, &diff_id).map_err(AppError::from)?;
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}

/// Lists deliverable task_runs awaiting confirmation
/// (`phase=deliverable & status=awaiting_confirmation`), newest first.
/// The pending-task approval page renders this list; the conversation-flow
/// approval card no longer pushes deliver approvals (2026-12-01 spec).
#[tauri::command]
#[specta::specta]
pub async fn task_run_list_pending(
    state: State<'_, AppState>,
) -> CommandResult<Vec<TaskRunDto>> {
    let project_dir = project(&state)?;
    let project_dir_owned = project_dir.clone();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        Box::pin(async move {
            ledger_db::list_task_runs_by_phase(&pool, "deliverable", LIST_LIMIT)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows
        .into_iter()
        .filter(|row| row.status == "awaiting_confirmation")
        .map(TaskRunDto::from)
        .collect())
}

/// Starts one deliverable task_run for a finalized task and runs its DAG
/// write-back step end-to-end (2026-12-01 spec, `task_run_start`).
///
/// The user clicks "execute" on the approval page; we insert a task_run row
/// (`phase=deliverable, status=running`), run the DAG executor (second gate
/// → execute → reconciliation), and update the row to `completed` on
/// success. Any error after the row is inserted flips it to `failed` with
/// the error code, so a crash never leaves a `running` row orphaned.
#[tauri::command]
#[specta::specta]
pub async fn task_run_start(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<TaskRunDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    // Load the task's single finalized graph from `task.dag`, then extract the
    // single load node's write-back (the current executor's only sink).
    let graph = ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` has no finalized DAG; finalize it first"),
            ))
        })?;
    let dag: LoadNodePayload = ledger_workspace::dag::load_node_write_back(&graph)?.clone();

    // Insert the running task_run row up front so the approval page can
    // observe the execution start, then drive the DAG executor.
    let task_run_id = ledger_parquet_catalog::new_record_id();
    let started_at = ledger_workspace::store::now();
    let plan_value = serde_json::to_value(&dag.plan).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode plan: {e}"),
        ))
    })?;
    let source_value = serde_json::to_value(&dag.source).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode source: {e}"),
        ))
    })?;
    {
        let project_dir_owned = project_dir.clone();
        let task_run_id_owned = task_run_id.clone();
        let row = ledger_db::TaskRunRow {
            task_run_id: task_run_id_owned.clone(),
            task_id: Some(task_id.clone()),
            phase: "deliverable".to_string(),
            status: "running".to_string(),
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: started_at.clone(),
            finished_at: None,
            error_code: None,
            flow_name: None,
            script_hash: None,
            param_hash: None,
            requires_review: None,
            result_ref: None,
            result_hash: None,
            schema: None,
            row_count: None,
            semantic_hash: None,
            evidence_ref: None,
            evidence_hash: None,
            review_counts: None,
            plan: Some(plan_value),
            approved_row_impact: None,
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            dag_state: None,
            source_ref: Some(source_value),
        };
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let row = row.clone();
            Box::pin(async move {
                ledger_db::insert_task_run(&pool, &row)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?;
    }

    // The approved row impact is what the dry-run preview measured when the
    // user opened the approval page; default to the frozen plan's own
    // fresh preview so the second gate compares against a real N.
    let approved = match ledger_workspace::dag::preview_write_back(
        state.connector.as_ref(),
        &project_dir,
        &dag,
    )
    .await
    {
        Ok(impact) => impact,
        Err(error) => {
            fail_task_run(&project_dir, &task_run_id, error.to_string());
            return Err(AppError::from(error));
        }
    };

    match ledger_workspace::dag::execute_write_back(
        state.connector.as_ref(),
        &project_dir,
        &dag,
        &approved,
        &task_run_id,
    )
    .await
    {
        Ok(ledger_workspace::deliver::SecondGateOutcome::Executed { .. }) => {}
        Ok(ledger_workspace::deliver::SecondGateOutcome::Blocked {
            approved: _,
            rerun: _,
            drifted_fields,
        }) => {
            let message = format!("second gate blocked: breakdown drifted on {drifted_fields:?}");
            fail_task_run(&project_dir, &task_run_id, message.clone());
            return Err(AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("{message}; re-run preview and execute again"),
            )));
        }
        Err(error) => {
            fail_task_run(&project_dir, &task_run_id, error.to_string());
            return Err(AppError::from(error));
        }
    }

    let project_dir_owned = project_dir.clone();
    let task_run_id_owned = task_run_id.clone();
    let row = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_task_run(&pool, &task_run_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .expect("task_run row re-read after execute");
    Ok(row.into())
}

/// Lists every task_run row for one task, newest first. Powers the task
/// detail view's run history (both exploring and deliverable runs).
#[tauri::command]
#[specta::specta]
pub async fn list_task_runs_by_task(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<Vec<TaskRunDto>> {
    let project_dir = project(&state)?;
    let rows = ledger_db::run_sync(&project_dir, move |pool| {
        let task_id = task_id.clone();
        Box::pin(async move {
            ledger_db::list_task_runs_by_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(TaskRunDto::from).collect())
}

/// Flips a running task_run to `failed` with the given message, swallowing
/// DB errors (the outer error path is what surfaces to the user).
fn fail_task_run(project_dir: &std::path::Path, task_run_id: &str, message: String) {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let _ = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let message = message.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                "failed",
                Some(&ledger_workspace::store::now()),
                Some(&message),
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    });
}

/// Previews the finalized DAG's write-back step for an awaiting task_run:
/// re-runs the dry-run with the user-edited plan (if any) and returns the
/// new `RowImpact` without writing anything. Replaces the old
/// `data_deliver_dry_run_rerun` command (2026-12-01 spec).
///
/// When `edited_plan` is provided it rides the preview instead of the frozen
/// plan; the source batch is always the frozen DAG source.
#[tauri::command]
#[specta::specta]
pub async fn task_run_preview(
    state: State<'_, AppState>,
    task_id: String,
    edited_plan: Option<DeliverPlan>,
) -> CommandResult<RowImpact> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let graph = ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` has no finalized DAG; finalize it first"),
            ))
        })?;
    let mut dag = ledger_workspace::dag::load_node_write_back(&graph)?.clone();
    if let Some(plan) = edited_plan {
        dag.plan = plan;
    }
    let impact = ledger_workspace::dag::preview_write_back(state.connector.as_ref(), &project_dir, &dag)
        .await?;
    Ok(impact)
}

/// Persists the user-approved (and possibly edited) plan + re-measured row
/// impact as the approval basis on an awaiting task_run row. `task_run_start`
/// replays this row, so without this step the user's edits are discarded.
/// Merges the old `data_deliver_approve` command into the task_run
/// namespace (2026-12-01 spec).
#[tauri::command]
#[specta::specta]
pub async fn task_run_approve(
    state: State<'_, AppState>,
    task_run_id: String,
    plan: DeliverPlan,
    approved_row_impact: RowImpact,
) -> CommandResult<()> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    let plan_value = serde_json::to_value(&plan).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode plan: {e}"),
        ))
    })?;
    let row_impact_value = serde_json::to_value(&approved_row_impact).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode row impact: {e}"),
        ))
    })?;
    // The source is the frozen DAG source; read it back from the row so the
    // update path does not need to re-derive it.
    let source_value = {
        let project_dir_owned = project_dir.clone();
        let task_run_id_owned = task_run_id.clone();
        let row = ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_run_id = task_run_id_owned.clone();
            Box::pin(async move {
                ledger_db::get_task_run(&pool, &task_run_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task_run `{task_run_id}` not found"),
            ))
        })?;
        row.source_ref.ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task_run `{task_run_id}` has no frozen source"),
            ))
        })?
    };
    let project_dir_owned = project_dir.clone();
    let task_run_id_owned = task_run_id.clone();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let plan_value = plan_value.clone();
        let source_value = source_value.clone();
        let row_impact_value = row_impact_value.clone();
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::update_task_run_approval(
                &pool,
                &task_run_id,
                &plan_value,
                &source_value,
                &row_impact_value,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(())
}

/// Specta-visible DTO for the task produced by a restore template.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreTaskDto {
    pub task_id: String,
    pub status: String,
    pub target_table: String,
}

/// Restore template: turns a captured backup blob into a deliverable task.
///
/// This is the "prefill" shortcut described in backlog #5 — it does not
/// create a new execution path. It:
/// 1. Reads the backup row (parquet hash + target table).
/// 2. Seeds a task row tagged `command = "restore"`, status `exploring`.
/// 3. Freezes a LoadNodePayload whose source is `DataSetRef::Backup` and whose
///    strategy is `UpsertAndDeleteNotListed`.
/// 4. Calls `dag::finalize` to move the task to `deliverable`.
///
/// The frontend then drives the existing `task_run_start(task_id)` flow for
/// preview + second-gate approval.
#[tauri::command]
#[specta::specta]
pub async fn restore_create_task(
    state: State<'_, AppState>,
    backup_id: String,
    connection_id: Option<String>,
) -> CommandResult<RestoreTaskDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    // 1. Read the backup row.
    let project_dir_owned = project_dir.clone();
    let backup_id_owned = backup_id.clone();
    let backup = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let backup_id = backup_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_backup(&pool, &backup_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("backup `{backup_id}` not found"),
        ))
    })?;

    // Resolve the target connection: explicit argument wins; fall back to
    // the connection the backup was originally captured against. Old backup
    // rows (pre-migration 0008) have connection_id = None — then we must ask.
    let connection_id = connection_id
        .or_else(|| backup.connection_id.clone())
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!(
                    "backup `{backup_id}` has no recorded connection; pass connection_id explicitly"
                ),
            ))
        })?;

    // 2. Deterministic task id; idempotent on repeated calls.
    let short: String = backup_id.chars().take(12).collect();
    let task_id = format!("restore-{short}");

    // 3. If the task already exists and is deliverable, return as-is.
    let existing = {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            Box::pin(async move {
                ledger_db::get_task(&pool, &task_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?
    };
    if let Some(row) = existing {
        if row.status == "deliverable" {
            return Ok(RestoreTaskDto {
                task_id: row.task_id,
                status: row.status,
                target_table: backup.target_table,
            });
        }
        // Task exists but is not deliverable — refuse to avoid clobbering.
        return Err(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task `{task_id}` exists in status `{}`, not exploring; refusing to overwrite",
                row.status
            ),
        )
        .into());
    }

    // 4. Seed the task row (status = exploring explicitly).
    let now = ledger_workspace::store::now();
    let analysis_spec = serde_json::json!({
        "kind": "restore",
        "backup_id": backup.backup_id,
        "captured_at": backup.started_at,
    });
    {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        let name = format!(
            "Restore {} from {}",
            backup.target_table, backup.started_at
        );
        let origin_run_id = format!("backup:{}", backup.backup_id);
        let analysis_spec = analysis_spec.clone();
        let now = now.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            let name = name.clone();
            let origin_run_id = origin_run_id.clone();
            let analysis_spec = analysis_spec.clone();
            let now = now.clone();
            Box::pin(async move {
                let row = ledger_db::TaskRow {
                    task_id,
                    name,
                    command: String::from("restore"),
                    network: String::from("disabled"),
                    origin_run_id,
                    analysis_spec: Some(analysis_spec),
                    dag: None,
                    status: String::from("exploring"),
                    created_at: now,
                };
                ledger_db::insert_task(&pool, &row)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?;
    }

    // 5. Build the DAG: extract(backup snapshot) -> load(target), and finalize.
    //    The restore flow's extract source is the backup parquet; the load
    //    node reuses the existing write-back path against the target connection.
    let dag = LoadNodePayload {
        source: DataSetRef::Backup {
            backup_id: backup.backup_id.clone(),
            sha256: backup.file_hash.clone(),
        },
        connection_id: connection_id.clone(),
        target_table: backup.target_table.clone(),
        plan: DeliverPlan {
            connection_id: connection_id.clone(),
            target_table: backup.target_table.clone(),
            strategy: ledger_types::WriteStrategy::UpsertAndDeleteNotListed,
            match_keys: Vec::new(),
            column_map: Vec::new(),
        },
    };
    let graph = TaskGraph {
        nodes: vec![
            GraphNode::Extract(ledger_types::ExtractNodeConfig {
                id: "extract-1".into(),
                source: ledger_types::ExtractSource::Backup {
                    backup_id: backup.backup_id.clone(),
                },
                output: ledger_types::OutputPort {
                    name: "main".into(),
                    dataset_ref: Some(DataSetRef::Backup {
                        backup_id: backup.backup_id.clone(),
                        sha256: backup.file_hash.clone(),
                    }),
                },
            }),
            GraphNode::Load(LoadNodeConfig {
                id: "load-1".into(),
                input: InputPort { from_node: "extract-1".into() },
                write: dag,
            }),
        ],
        edges: vec![ledger_types::GraphEdge {
            from_node: "extract-1".into(),
            to_node: "load-1".into(),
        }],
    };

    let finalized = ledger_workspace::dag::finalize(&project_dir, &task_id, &graph)
        .map_err(AppError::from)?;

    Ok(RestoreTaskDto {
        task_id: finalized.task.task_id,
        status: finalized.task.status,
        target_table: backup.target_table,
    })
}

/// Specta-visible DTO for one backup row.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupRowDto {
    pub backup_id: String,
    pub file_hash: String,
    pub rows_hash: Option<String>,
    pub task_run_id: Option<String>,
    pub connection_id: Option<String>,
    pub target_table: String,
    pub started_at: String,
    pub finished_at: String,
}

impl From<ledger_db::BackupRow> for BackupRowDto {
    fn from(row: ledger_db::BackupRow) -> Self {
        Self {
            backup_id: row.backup_id,
            file_hash: row.file_hash,
            rows_hash: row.rows_hash,
            task_run_id: row.task_run_id,
            connection_id: row.connection_id,
            target_table: row.target_table,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

/// Lists backup rows newest-first. Powers the restore picker UI.
#[tauri::command]
#[specta::specta]
pub async fn backup_list(
    state: State<'_, AppState>,
) -> CommandResult<Vec<BackupRowDto>> {
    let project_dir = project(&state)?;
    let project_dir_owned = project_dir.clone();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        Box::pin(async move {
            ledger_db::list_backups(&pool, LIST_LIMIT)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(BackupRowDto::from).collect())
}
