use serde::Serialize;
use tauri::State;

use super::LIST_LIMIT;
use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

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
pub async fn backup_list(state: State<'_, AppState>) -> CommandResult<Vec<BackupRowDto>> {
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
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(BackupRowDto::from).collect())
}
