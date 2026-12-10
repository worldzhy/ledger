//! Task intent writes and session binding.
//!
//! The database owns compare-and-set primitives; this module applies the
//! user-facing task lifecycle and maps conflicts to the shared error vocabulary.

use std::path::Path;

use ledger_db::TaskRow;

use crate::error::{workspace_error, ErrorCode, WorkspaceError};

/// Maximum task-intent size accepted at every user and Agent write boundary.
pub const MAX_TASK_DESCRIPTION_CHARS: usize = 16_000;

/// Rejects descriptions that cannot be safely carried in every model turn.
pub fn validate_description(description: &str) -> Result<(), WorkspaceError> {
    let actual = description.chars().count();
    if actual <= MAX_TASK_DESCRIPTION_CHARS {
        return Ok(());
    }
    Err(workspace_error(
        ErrorCode::InvalidRequest,
        format!(
            "task description has {actual} characters; the maximum is {MAX_TASK_DESCRIPTION_CHARS}"
        ),
    ))
}

/// Finds the unique task created for a conversation session.
pub fn for_session(
    project_dir: &Path,
    session_id: &str,
) -> Result<Option<TaskRow>, WorkspaceError> {
    let session_id = session_id.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_tasks(&pool)
                .await
                .map_err(|error| ledger_db::DbError::Other(error.to_string()))
        })
    })
    .map_err(map_db_error)?
    .into_iter()
    .try_fold(None, |found, task| {
        let matches = task
            .provenance
            .as_ref()
            .and_then(|value| value.get("sessionId"))
            .and_then(serde_json::Value::as_str)
            == Some(session_id.as_str());
        if !matches {
            return Ok(found);
        }
        if found.is_some() {
            return Err(workspace_error(
                ErrorCode::WriteConflict,
                format!("session `{session_id}` is linked to more than one task"),
            ));
        }
        Ok(Some(task))
    })
}

/// Replaces the current Markdown description without overwriting a newer revision.
pub fn update_description(
    project_dir: &Path,
    task_id: &str,
    description: &str,
    expected_description_revision: i64,
) -> Result<TaskRow, WorkspaceError> {
    validate_description(description)?;
    let task_id_owned = task_id.to_string();
    let description_owned = description.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        let task_id = task_id_owned.clone();
        let description = description_owned.clone();
        Box::pin(async move {
            let current = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|error| ledger_db::DbError::Other(error.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::NotFound(format!("task `{task_id}` not found"))
                })?;
            if current.status == "archived" {
                return Err(ledger_db::DbError::Other(format!(
                    "task `{task_id}` is archived and cannot be edited"
                )));
            }
            ensure_revision(&current, expected_description_revision)?;
            if current.description == description {
                return Ok(current);
            }
            let updated = ledger_db::update_task_description(
                &pool,
                &task_id,
                &description,
                expected_description_revision,
            )
            .await
            .map_err(|error| ledger_db::DbError::Other(error.to_string()))?;
            if !updated {
                let latest = ledger_db::get_task(&pool, &task_id)
                    .await
                    .map_err(|error| ledger_db::DbError::Other(error.to_string()))?
                    .ok_or_else(|| {
                        ledger_db::DbError::NotFound(format!("task `{task_id}` not found"))
                    })?;
                return Err(ledger_db::DbError::Conflict(format!(
                    "task `{task_id}` is now at description revision {}",
                    latest.description_revision
                )));
            }
            ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|error| ledger_db::DbError::Other(error.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::NotFound(format!("task `{task_id}` not found after update"))
                })
        })
    })
    .map_err(map_db_error)
}

/// Confirms the stored DAG for the current description without changing the graph.
pub fn confirm_dag(
    project_dir: &Path,
    task_id: &str,
    expected_description_revision: i64,
    expected_dag_hash: Option<&str>,
) -> Result<TaskRow, WorkspaceError> {
    let task_id_owned = task_id.to_string();
    let expected_dag_hash = expected_dag_hash.map(str::to_string);
    ledger_db::run_sync(project_dir, move |pool| {
        let task_id = task_id_owned.clone();
        let expected_dag_hash = expected_dag_hash.clone();
        Box::pin(async move {
            let current = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|error| ledger_db::DbError::Other(error.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::NotFound(format!("task `{task_id}` not found"))
                })?;
            ensure_revision(&current, expected_description_revision)?;
            if current.status != "exploring" || current.dag.is_none() {
                return Err(ledger_db::DbError::Other(format!(
                    "task `{task_id}` has no stored DAG awaiting confirmation"
                )));
            }
            let confirmed = ledger_db::confirm_task_dag(
                &pool,
                &task_id,
                expected_description_revision,
                expected_dag_hash.as_deref(),
            )
            .await?;
            if !confirmed {
                return Err(ledger_db::DbError::Conflict(format!(
                    "task `{task_id}` changed while confirming the DAG"
                )));
            }
            ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|error| ledger_db::DbError::Other(error.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::NotFound(format!(
                        "task `{task_id}` not found after confirmation"
                    ))
                })
        })
    })
    .map_err(map_db_error)
}

fn ensure_revision(task: &TaskRow, expected: i64) -> ledger_db::Result<()> {
    if task.description_revision == expected {
        return Ok(());
    }
    Err(ledger_db::DbError::Conflict(format!(
        "task `{}` is now at description revision {}; reload before writing revision {expected}",
        task.task_id, task.description_revision
    )))
}

fn map_db_error(error: ledger_db::DbError) -> WorkspaceError {
    match error {
        ledger_db::DbError::Conflict(message) => workspace_error(ErrorCode::WriteConflict, message),
        ledger_db::DbError::NotFound(message) => {
            workspace_error(ErrorCode::ResourceNotFound, message)
        }
        ledger_db::DbError::Other(message) if message.contains("archived") => {
            workspace_error(ErrorCode::InvalidRequest, message)
        }
        other => workspace_error(ErrorCode::Internal, format!("ledger.db: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_task(project_dir: &Path, session_id: &str) {
        let session_id = session_id.to_string();
        ledger_db::run_sync(project_dir, move |pool| {
            Box::pin(async move {
                let row = TaskRow {
                    task_id: String::from("task-1"),
                    name: String::from("Monthly close"),
                    command: String::new(),
                    network: String::from("disabled"),
                    origin_run_id: String::new(),
                    provenance: Some(serde_json::json!({"sessionId": session_id})),
                    description: String::from("Close the month"),
                    description_revision: 0,
                    dag: Some(serde_json::json!({"nodes": [], "edges": []})),
                    dag_description_revision: Some(0),
                    status: String::from("deliverable"),
                    pinned: false,
                    created_at: String::from("2026-12-09T00:00:00Z"),
                };
                ledger_db::insert_task(&pool, &row)
                    .await
                    .map_err(|error| ledger_db::DbError::Other(error.to_string()))
            })
        })
        .expect("seed task");
    }

    #[test]
    fn description_writes_are_versioned_and_require_reconfirmation() {
        let directory = tempfile::tempdir().expect("tempdir");
        seed_task(directory.path(), "session-1");

        let unchanged = update_description(directory.path(), "task-1", "Close the month", 0)
            .expect("same text is a no-op");
        assert_eq!(unchanged.description_revision, 0);
        assert_eq!(unchanged.status, "deliverable");

        let updated = update_description(directory.path(), "task-1", "Close two months", 0)
            .expect("update description");
        assert_eq!(updated.description_revision, 1);
        assert_eq!(updated.description_revision - 1, 0);
        assert_eq!(updated.status, "exploring");
        assert_eq!(updated.dag_description_revision, Some(0));
        assert!(updated.dag.is_some());

        let conflict = update_description(directory.path(), "task-1", "Stale edit", 0)
            .expect_err("stale write must fail");
        assert_eq!(conflict.error_code(), ErrorCode::WriteConflict);

        let stale_graph = confirm_dag(directory.path(), "task-1", 1, Some(&"0".repeat(64)))
            .expect_err("a superseded graph must not be confirmed");
        assert_eq!(stale_graph.error_code(), ErrorCode::WriteConflict);

        let confirmed = confirm_dag(
            directory.path(),
            "task-1",
            1,
            ledger_db::dag_hash(updated.dag.as_ref()).as_deref(),
        )
        .expect("reconfirm stored DAG");
        assert_eq!(confirmed.status, "deliverable");
        assert_eq!(confirmed.dag_description_revision, Some(1));
    }

    #[test]
    fn concurrent_description_writes_have_one_winner() {
        let directory = tempfile::tempdir().expect("tempdir");
        seed_task(directory.path(), "session-1");
        let results = std::thread::scope(|scope| {
            let handles = ["First edit", "Second edit"].map(|description| {
                scope.spawn(|| update_description(directory.path(), "task-1", description, 0))
            });
            handles.map(|handle| handle.join().expect("writer thread"))
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let conflict = results
            .iter()
            .find_map(|result| result.as_ref().err())
            .expect("one conflict");
        assert_eq!(conflict.error_code(), ErrorCode::WriteConflict);
    }

    #[test]
    fn description_size_limit_rejects_oversize_writes_without_truncating() {
        let directory = tempfile::tempdir().expect("tempdir");
        seed_task(directory.path(), "session-1");
        let oversized = "x".repeat(MAX_TASK_DESCRIPTION_CHARS + 1);

        let error = update_description(directory.path(), "task-1", &oversized, 0)
            .expect_err("oversize description must fail");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        let unchanged = for_session(directory.path(), "session-1")
            .expect("reload task")
            .expect("task");
        assert_eq!(unchanged.description, "Close the month");
        assert_eq!(unchanged.description_revision, 0);

        let at_limit = "界".repeat(MAX_TASK_DESCRIPTION_CHARS);
        let updated = update_description(directory.path(), "task-1", &at_limit, 0)
            .expect("Unicode character boundary accepts the limit");
        assert_eq!(updated.description, at_limit);
        assert_eq!(updated.description_revision, 1);
    }

    #[test]
    fn archived_descriptions_are_read_only() {
        let directory = tempfile::tempdir().expect("tempdir");
        seed_task(directory.path(), "session-1");
        ledger_db::run_sync(directory.path(), |pool| {
            Box::pin(async move {
                ledger_db::update_task_status(&pool, "task-1", "archived")
                    .await
                    .map_err(|error| ledger_db::DbError::Other(error.to_string()))
            })
        })
        .expect("archive");
        let error = update_description(directory.path(), "task-1", "New text", 0)
            .expect_err("archived task cannot change");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
    }
}
