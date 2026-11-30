//! Finalized-DAG persistence and replay (2026-12-01 spec: task state
//! machine + DAG executor, decision D1=A).
//!
//! An exploring-phase agent session produces candidate write-backs. When the
//! agent calls `task.finalize`, one candidate [`DagWriteBack`] is frozen into
//! an `analysis_dag` row and the task transitions `exploring` → `deliverable`.
//! The Tauri-side executor ([`task_run_start`](crate::deliver) flow) then
//! replays that exact definition for every deliverable task_run.
//!
//! The DAG is stored as its own content-addressed parquet index row: the
//! JSON definition is hashed, the full sha256 is `blob_hash` (FK target),
//! and the first 12 hex chars are `dag_id` (per the `analysis_dag` schema
//! convention `dag_id = blob hash prefix`).

use std::path::Path;

use ledger_db::{AnalysisDagRow, TaskRow};
use ledger_types::{DagWriteBack, DataSetRef};
use serde_json::json;

use crate::error::{data_error, DataError, ErrorCode};
use crate::store;

/// Outcome of [`finalize`]: the frozen DAG row plus the updated task row.
#[derive(Debug, Clone)]
pub struct FinalizedDag {
    pub dag: AnalysisDagRow,
    pub task: TaskRow,
}

/// Freezes one exploring-phase candidate write-back into the task's
/// deliverable DAG and transitions the task `exploring` → `deliverable`
/// (D2=A).
///
/// Fails closed when: the task does not exist; the task is not `exploring`
/// (already finalized — a re-finalize is a separate decision, not a silent
/// overwrite); or the source is neither an extraction batch nor a backup
/// (only those can be a deliver source today).
pub fn finalize(
    project_dir: &Path,
    task_id: &str,
    dag: &DagWriteBack,
) -> Result<FinalizedDag, DataError> {
    validate_source(&dag.source)?;

    // Serialize the definition deterministically so the content hash is a
    // real fingerprint of what the executor will replay.
    let definition = serde_json::to_vec(dag)
        .map_err(|e| data_error(ErrorCode::Internal, format!("encode dag definition: {e}")))?;
    let blob_hash = store::sha256_hex(&definition);
    let dag_id = blob_hash
        .get(..12)
        .unwrap_or(&blob_hash)
        .to_string();

    let dir_for_store = project_dir.to_path_buf();
    let project_dir_owned = project_dir.to_path_buf();
    let task_id_owned = task_id.to_string();
    let dag_id_owned = dag_id.clone();
    let blob_hash_owned = blob_hash.clone();
    let dag_schema = serde_json::to_value(dag)
        .map_err(|e| data_error(ErrorCode::Internal, format!("encode dag schema: {e}")))?;
    let now = store::now();

    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        let dag_id = dag_id_owned.clone();
        let blob_hash = blob_hash_owned.clone();
        let dag_schema = dag_schema.clone();
        let now = now.clone();
        Box::pin(async move {
            let task = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("task `{task_id}` not found"))
                })?;
            if task.status != "exploring" {
                return Err(ledger_db::DbError::Other(format!(
                    "task `{task_id}` is in status `{}`, not exploring; re-finalizing is not allowed",
                    task.status
                )));
            }
            // The DAG definition itself is its content-addressed blob: keep
            // the index row the FK points at without touching the parquet
            // bytes layout (the JSON is small; no blob file is written).
            ledger_db::ParquetStore::new(&dir_for_store, pool.clone())
                .await?
                .touch_index(&blob_hash, definition.len() as i64, None)
                .await?;
            let row = AnalysisDagRow {
                dag_id: dag_id.clone(),
                blob_hash: blob_hash.clone(),
                note: None,
                source_task_run_id: None,
                dag_schema,
                created_at: now.clone(),
                created_by: json!({ "kind": "agent", "taskId": task_id }),
            };
            ledger_db::insert_analysis_dag(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            ledger_db::update_task_status(&pool, &task_id, "deliverable")
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let task = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .expect("task row re-read after status update");
            Ok(FinalizedDag { dag: row, task })
        })
    })
    .map_err(|e| match e {
        ledger_db::DbError::Other(message) if message.starts_with("task `") => {
            data_error(ErrorCode::InvalidRequest, message)
        }
        other => data_error(ErrorCode::Internal, format!("ledger.db: {other}")),
    })
}

/// Loads the task's most recent finalized DAG definition.
///
/// Returns `None` when the task has no finalized DAG (still exploring).
/// Fails when the row exists but `dag_schema` is not a [`DagWriteBack`].
pub fn load_finalized(project_dir: &Path, task_id: &str) -> Result<Option<DagWriteBack>, DataError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_id_owned = task_id.to_string();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_analysis_dags_by_task(&pool, &task_id, 1)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let dag: DagWriteBack = serde_json::from_value(row.dag_schema).map_err(|e| {
        data_error(
            ErrorCode::Internal,
            format!("decode dag_schema for dag `{}`: {e}", row.dag_id),
        )
    })?;
    Ok(Some(dag))
}

/// Reads the finalized DAG row (including `dag_id`) for one task.
///
/// The executor stamps `task_run.source_dag_id` with this id so every
/// deliverable run is traceable back to the definition it replayed.
pub fn load_finalized_row(
    project_dir: &Path,
    task_id: &str,
) -> Result<Option<AnalysisDagRow>, DataError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_id_owned = task_id.to_string();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_analysis_dags_by_task(&pool, &task_id, 1)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    Ok(rows.into_iter().next())
}

/// Shared source validity check: only an extraction batch or a backup can be
/// the deliver source today (mirrors `deliver::source_schema`).
fn validate_source(source: &DataSetRef) -> Result<(), DataError> {
    match source {
        DataSetRef::ExtractionBatch { .. } | DataSetRef::Backup { .. } => Ok(()),
        _ => Err(DataError::InvalidRequest(
            "only an extraction batch or a backup can be the deliver source".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{DeliverColumnMap, NetworkPolicy, RepeatableTask, WriteStrategy};

    fn seed_task(project_dir: &Path, task_id: &str) {
        let task = RepeatableTask {
            id: task_id.to_string(),
            name: String::from("monthly"),
            command: format!("python3 report_{task_id}.py"),
            network: NetworkPolicy::Disabled,
            origin_run_id: String::from("run-1"),
            created_at: store::now(),
            analysis: None,
        };
        crate::workbench::tasks::add(project_dir, task).expect("seed task");
    }

    fn sample_dag() -> DagWriteBack {
        DagWriteBack {
            source: DataSetRef::ExtractionBatch {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
                extraction_id: String::from("batch-1"),
            },
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            plan: ledger_types::DeliverPlan {
                connection_id: String::from("conn"),
                target_table: String::from("public.customers"),
                strategy: WriteStrategy::UpdateListed,
                match_keys: vec![String::from("id")],
                column_map: vec![DeliverColumnMap {
                    source: String::from("name"),
                    target: String::from("name"),
                }],
            },
        }
    }

    #[test]
    fn finalize_moves_exploring_task_to_deliverable_and_stores_dag() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");

        let finalized = finalize(project_dir, "task-1", &sample_dag()).expect("finalize");
        assert_eq!(finalized.task.status, "deliverable");
        assert_eq!(finalized.dag.source_task_run_id, None);

        let loaded = load_finalized(project_dir, "task-1")
            .expect("load")
            .expect("dag present");
        assert_eq!(loaded, sample_dag());

        let row = load_finalized_row(project_dir, "task-1")
            .expect("row")
            .expect("dag row present");
        assert_eq!(row.dag_id, row.blob_hash[..12]);
    }

    #[test]
    fn finalize_rejects_non_exploring_tasks_and_invalid_sources() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");

        // First finalize succeeds.
        finalize(project_dir, "task-1", &sample_dag()).expect("first finalize");
        // Second finalize on the now-deliverable task is rejected.
        assert!(finalize(project_dir, "task-1", &sample_dag()).is_err());

        // A task with a non-deliver source cannot be finalized.
        seed_task(project_dir, "task-2");
        let bad = DagWriteBack {
            source: DataSetRef::ProjectFile {
                path: String::from("x.parquet"),
                sha256: String::from("abc"),
            },
            ..sample_dag()
        };
        assert!(finalize(project_dir, "task-2", &bad).is_err());

        // Unknown task id.
        assert!(finalize(project_dir, "missing", &sample_dag()).is_err());
    }
}
