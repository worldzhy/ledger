use ledger_types::{DatasetRef, DeliverPlan, GraphNode, InputPort, LoadNodeConfig, TaskGraph};
use serde::Serialize;
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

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
/// 3. Freezes a LoadNodePayload whose source is `DatasetRef::Backup` and whose
///    strategy is `UpsertAndDeleteNotListed`.
/// 4. Calls `dag::finalize` to move the task to `deliverable`.
///
/// The frontend then drives the existing `task_run_start(task_id)` flow for
/// preview + second-gate approval.
#[tauri::command]
#[specta::specta]
pub async fn task_create_restore(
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
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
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
            AppError::from(ledger_workspace::error::workspace_error(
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
            AppError::from(ledger_workspace::error::workspace_error(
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
        return Err(ledger_workspace::error::workspace_error(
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
    let provenance = serde_json::json!({
        "kind": "restore",
        "backup_id": backup.backup_id,
        "captured_at": backup.started_at,
    });
    {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        let name = format!("Restore {} from {}", backup.target_table, backup.started_at);
        let origin_run_id = format!("backup:{}", backup.backup_id);
        let description = format!(
            "# Objective\n\nRestore `{}` from backup `{}`.\n\n# Acceptance criteria\n\n- Restore the selected backup into the configured target connection.",
            backup.target_table, backup.backup_id
        );
        let provenance = provenance.clone();
        let now = now.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            let name = name.clone();
            let origin_run_id = origin_run_id.clone();
            let provenance = provenance.clone();
            let now = now.clone();
            Box::pin(async move {
                let row = ledger_db::TaskRow {
                    task_id,
                    name,
                    command: String::from("restore"),
                    network: String::from("disabled"),
                    origin_run_id,
                    provenance: Some(provenance),
                    description,
                    description_revision: 0,
                    dag: None,
                    dag_description_revision: None,
                    status: String::from("exploring"),
                    pinned: false,
                    created_at: now,
                };
                ledger_db::insert_task(&pool, &row)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?;
    }

    // 5. Build the DAG: a single load node whose InputPort is the backup
    //    snapshot. No extract relay needed — the load node reads the backup
    //    parquet directly via InputPort::Dataset.
    let plan = DeliverPlan {
        connection_id: connection_id.clone(),
        target_table: backup.target_table.clone(),
        strategy: ledger_types::WriteStrategy::UpsertAndDeleteNotListed,
        match_keys: Vec::new(),
        column_map: Vec::new(),
    };
    let dataset = DatasetRef::Backup {
        backup_id: backup.backup_id.clone(),
        sha256: backup.file_hash.clone(),
    };
    let graph = TaskGraph {
        nodes: vec![GraphNode::Load(LoadNodeConfig {
            id: "load-1".into(),
            input: InputPort::Dataset {
                dataset: dataset.clone(),
            },
            delivery: plan,
        })],
        edges: vec![],
    };

    let finalized = ledger_workspace::dag::finalize(&project_dir, &task_id, &graph, 0)
        .map_err(AppError::from)?;

    Ok(RestoreTaskDto {
        task_id: finalized.task.task_id,
        status: finalized.task.status,
        target_table: backup.target_table,
    })
}
