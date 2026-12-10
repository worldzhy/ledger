//! task_run persistence (2026-12-01 design finalization).
//!
//! Merges the former transform-run and deliver-run tables into one row per
//! execution of a task. The `phase` field distinguishes the two usages:
//!
//! - `exploring`: the task is still being explored (DAG not finalized).
//!   The run only performs a candidate DAG pass plus a dry-run preview.
//!   Statuses: `dry_running` | `ready` | `cancelled`.
//!
//! - `deliverable`: the DAG is finalized; the run performs a real pass and
//!   a real write-back to the customer database.
//!   Statuses: `running` | `awaiting_confirmation` | `completed` | `failed`
//!   | `cancelled`.
//!
//! Transform products are NOT stored here: they live in `transform_run`, so a
//! run row only carries the generic audit fields plus the deliverable plan
//! columns (`plan`, `approved_row_impact`, …).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::{DbError, Result};

pub use ledger_types::{TaskRunPhase, TaskRunStatus};

/// One row of the `task_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunRow {
    pub task_run_id: String,
    /// The task this run belongs to; `None` while an exploring run is not yet
    /// tied to a finalized task row.
    pub task_id: Option<String>,
    pub phase: TaskRunPhase,
    pub status: TaskRunStatus,
    // Generic run audit.
    pub inputs: Option<Value>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_code: Option<String>,
    // Deliverable artifacts.
    pub plan: Option<Value>,
    pub approved_row_impact: Option<Value>,
    pub rerun_row_impact: Option<Value>,
    pub second_gate_passed: Option<bool>,
    pub written_rows: Option<i64>,
    pub reconciliation: Option<Value>,
    /// Stepwise pause state: current node index + completed nodes + pause
    /// reason. `None` until a stepwise run pauses at a node boundary.
    pub dag_state: Option<Value>,
    /// The frozen source (DatasetRef) this deliver writes from.
    pub source_ref: Option<Value>,
}

const SELECT_COLS: &str = concat!(
    "task_run_id, task_id, phase, status, ",
    "inputs, initiated_by, retry_of, started_at, finished_at, error_code, ",
    "plan, approved_row_impact, rerun_row_impact, second_gate_passed, written_rows, reconciliation, dag_state, source_ref"
);

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<TaskRunRow> {
    let phase: String = r.try_get("phase")?;
    let phase = TaskRunPhase::from_stored(&phase)
        .map_err(|error| DbError::Decode(format!("task_run.phase: {error}")))?;
    let status: String = r.try_get("status")?;
    let status = TaskRunStatus::from_stored(&status)
        .map_err(|error| DbError::Decode(format!("task_run.status: {error}")))?;
    Ok(TaskRunRow {
        task_run_id: r.try_get("task_run_id")?,
        task_id: r.try_get("task_id")?,
        phase,
        status,
        inputs: r.try_get("inputs")?,
        initiated_by: r.try_get("initiated_by")?,
        retry_of: r.try_get("retry_of")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
        error_code: r.try_get("error_code")?,
        plan: r.try_get("plan")?,
        approved_row_impact: r.try_get("approved_row_impact")?,
        rerun_row_impact: r.try_get("rerun_row_impact")?,
        second_gate_passed: r.try_get("second_gate_passed")?,
        written_rows: r.try_get("written_rows")?,
        reconciliation: r.try_get("reconciliation")?,
        dag_state: r.try_get("dag_state")?,
        source_ref: r.try_get("source_ref")?,
    })
}

/// Inserts a task_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &TaskRunRow) -> Result<()> {
    insert_row(pool, row).await
}

/// Inserts a new deliverable run only while its task still confirms the current
/// description. This closes the race between graph loading and run creation.
pub async fn insert_deliverable(
    pool: &SqlitePool,
    row: &TaskRunRow,
    expected_dag_hash: &str,
) -> Result<()> {
    if row.phase != TaskRunPhase::Deliverable {
        return Err(DbError::Other(
            "runnable run insertion requires the deliverable phase".to_string(),
        ));
    }
    let task_id = row
        .task_id
        .as_deref()
        .ok_or_else(|| DbError::Other("runnable run insertion requires a task id".to_string()))?;
    let mut transaction = pool.begin().await?;
    let current = sqlx::query(
        "SELECT dag FROM task
         WHERE task_id = ? AND status = 'deliverable' AND dag IS NOT NULL
           AND dag_description_revision = description_revision",
    )
    .bind(task_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(current) = current else {
        return Err(DbError::Conflict(format!(
            "task `{task_id}` is not runnable for the current description revision"
        )));
    };
    let dag: Option<Value> = current.try_get("dag")?;
    if crate::dag_hash(dag.as_ref()).as_deref() != Some(expected_dag_hash) {
        return Err(DbError::Conflict(format!(
            "task `{task_id}` DAG changed before the run was created"
        )));
    }
    insert_row(&mut *transaction, row).await?;
    transaction.commit().await?;
    Ok(())
}

/// Revalidates an existing preview against its task before rerunning producers.
pub async fn ensure_runnable_run(pool: &SqlitePool, task_run_id: &str) -> Result<()> {
    let runnable: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM task_run
         JOIN task ON task.task_id = task_run.task_id
         WHERE task_run.task_run_id = ? AND task_run.phase = 'deliverable'
           AND task.status = 'deliverable' AND task.dag IS NOT NULL
           AND task.dag_description_revision = task.description_revision",
    )
    .bind(task_run_id)
    .fetch_optional(pool)
    .await?;
    if runnable.is_some() {
        return Ok(());
    }
    Err(DbError::Conflict(format!(
        "task_run `{task_run_id}` is not runnable for the current description revision"
    )))
}

/// Marks an execute pass running only if its task remains runnable. The check
/// and state transition commit atomically with respect to description writes.
pub async fn mark_runnable_running(pool: &SqlitePool, task_run_id: &str) -> Result<()> {
    let mut transaction = pool.begin().await?;
    let runnable: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM task_run
         JOIN task ON task.task_id = task_run.task_id
         WHERE task_run.task_run_id = ? AND task_run.phase = 'deliverable'
           AND task.status = 'deliverable' AND task.dag IS NOT NULL
           AND task.dag_description_revision = task.description_revision",
    )
    .bind(task_run_id)
    .fetch_optional(&mut *transaction)
    .await?;
    if runnable.is_none() {
        return Err(DbError::Conflict(format!(
            "task_run `{task_run_id}` is not runnable for the current description revision"
        )));
    }
    sqlx::query("UPDATE task_run SET status = 'running', error_code = NULL WHERE task_run_id = ?")
        .bind(task_run_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

async fn insert_row<'e, E>(executor: E, row: &TaskRunRow) -> Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query(&format!(
        "INSERT INTO task_run ({SELECT_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))
    .bind(&row.task_run_id)
    .bind(&row.task_id)
    .bind(row.phase.as_str())
    .bind(row.status.as_str())
    .bind(&row.inputs)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .bind(&row.error_code)
    .bind(&row.plan)
    .bind(&row.approved_row_impact)
    .bind(&row.rerun_row_impact)
    .bind(row.second_gate_passed)
    .bind(row.written_rows)
    .bind(&row.reconciliation)
    .bind(&row.dag_state)
    .bind(&row.source_ref)
    .execute(executor)
    .await?;
    Ok(())
}

/// Fetches a task_run row by id.
pub async fn get(pool: &SqlitePool, task_run_id: &str) -> Result<Option<TaskRunRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run WHERE task_run_id = ?"
    ))
    .bind(task_run_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_from).transpose()
}

/// Lists task_run rows by phase, newest first. Used by the approval card to
/// find deliverable runs awaiting confirmation.
pub async fn list_by_phase(
    pool: &SqlitePool,
    phase: TaskRunPhase,
    limit: usize,
) -> Result<Vec<TaskRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run WHERE phase = ? ORDER BY started_at DESC LIMIT ?"
    ))
    .bind(phase.as_str())
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Lists task_run rows in one lifecycle state, newest first.
///
/// Startup recovery uses this to find runs a dead process left `running`.
pub async fn list_by_status(pool: &SqlitePool, status: TaskRunStatus) -> Result<Vec<TaskRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run WHERE status = ? ORDER BY started_at DESC"
    ))
    .bind(status.as_str())
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Lists task_run rows for one task, newest first. Powers the task detail
/// view's run history.
pub async fn list_by_task_id(pool: &SqlitePool, task_id: &str) -> Result<Vec<TaskRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run WHERE task_id = ? ORDER BY started_at DESC"
    ))
    .bind(task_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Updates status on an existing row. Used by the approval workflow to move
/// a deliverable run from `awaiting_confirmation` to `completed` / `failed`
/// / `cancelled`.
#[allow(clippy::too_many_arguments)]
pub async fn update_status(
    pool: &SqlitePool,
    task_run_id: &str,
    status: TaskRunStatus,
    finished_at: Option<&str>,
    error_code: Option<&str>,
    approved_row_impact: Option<&Value>,
    rerun_row_impact: Option<&Value>,
    second_gate_passed: Option<bool>,
    written_rows: Option<i64>,
    reconciliation: Option<&Value>,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_run SET
            status = ?,
            finished_at = COALESCE(?, finished_at),
            error_code = ?,
            approved_row_impact = COALESCE(?, approved_row_impact),
            rerun_row_impact = COALESCE(?, rerun_row_impact),
            second_gate_passed = COALESCE(?, second_gate_passed),
            written_rows = COALESCE(?, written_rows),
            reconciliation = COALESCE(?, reconciliation)
         WHERE task_run_id = ?",
    )
    .bind(status.as_str())
    .bind(finished_at)
    .bind(error_code)
    .bind(approved_row_impact)
    .bind(rerun_row_impact)
    .bind(second_gate_passed)
    .bind(written_rows)
    .bind(reconciliation)
    .bind(task_run_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes a task_run row (retention).
pub async fn delete(pool: &SqlitePool, task_run_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM task_run WHERE task_run_id = ?")
        .bind(task_run_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Updates the approval basis on an awaiting_confirmation deliverable task_run.
/// Used by the approval card to persist the user-edited plan, source, and
/// re-measured row impact before the execute pass runs.
pub async fn update_approval(
    pool: &SqlitePool,
    task_run_id: &str,
    plan: &Value,
    source_ref: &Value,
    approved_row_impact: &Value,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_run
         SET plan = ?, source_ref = ?, approved_row_impact = ?
         WHERE task_run_id = ? AND phase = 'deliverable' AND status = 'awaiting_confirmation'",
    )
    .bind(plan)
    .bind(source_ref)
    .bind(approved_row_impact)
    .bind(task_run_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Updates the stepwise pause state on a running task_run. Called by the DAG
/// executor after every node (and before every stepwise pause) so the Tauri
/// layer can observe intermediate progress.
pub async fn update_dag_state(
    pool: &SqlitePool,
    task_run_id: &str,
    dag_state: Value,
) -> Result<()> {
    sqlx::query("UPDATE task_run SET dag_state = ? WHERE task_run_id = ?")
        .bind(dag_state)
        .bind(task_run_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exploring_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        // Insert a task row first (FK).
        sqlx::query(
            "INSERT INTO task (task_id, name, command, network, origin_run_id, provenance, created_at, status)
             VALUES (?, ?, ?, ?, ?, NULL, ?, 'exploring')",
        )
        .bind("task-1")
        .bind("sales")
        .bind("python3 report.py")
        .bind("disabled")
        .bind("run-1")
        .bind("2026-12-01T00:00:00Z")
        .execute(&pool)
        .await
        .expect("insert task row");

        let row = TaskRunRow {
            task_run_id: "tr-1".to_string(),
            task_id: Some("task-1".to_string()),
            phase: TaskRunPhase::Exploring,
            status: TaskRunStatus::Ready,
            inputs: Some(serde_json::json!([])),
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: "2026-12-01T00:00:00Z".to_string(),
            finished_at: Some("2026-12-01T00:05:00Z".to_string()),
            error_code: None,
            plan: None,
            approved_row_impact: None,
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            dag_state: None,
            source_ref: None,
        };
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "tr-1").await.expect("get").expect("present");
        assert_eq!(fetched.phase, TaskRunPhase::Exploring);
        assert_eq!(fetched.status, TaskRunStatus::Ready);
        assert_eq!(fetched.inputs, Some(serde_json::json!([])));

        let list = list_by_phase(&pool, TaskRunPhase::Exploring, 10)
            .await
            .expect("list");
        assert_eq!(list.len(), 1);
    }

    #[tokio::test]
    async fn deliverable_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        sqlx::query(
            "INSERT INTO task (task_id, name, command, network, origin_run_id, provenance, created_at, status)
             VALUES (?, ?, ?, ?, ?, NULL, ?, 'deliverable')",
        )
        .bind("task-2")
        .bind("monthly")
        .bind("python3 monthly.py")
        .bind("disabled")
        .bind("run-2")
        .bind("2026-12-01T00:00:00Z")
        .execute(&pool)
        .await
        .expect("insert task row");

        let row = TaskRunRow {
            task_run_id: "tr-2".to_string(),
            task_id: Some("task-2".to_string()),
            phase: TaskRunPhase::Deliverable,
            status: TaskRunStatus::Completed,
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: "2026-12-01T00:10:00Z".to_string(),
            finished_at: Some("2026-12-01T00:15:00Z".to_string()),
            error_code: None,
            plan: Some(serde_json::json!({"strategy": "updateListed"})),
            approved_row_impact: Some(serde_json::json!({"affectedRows": 100})),
            rerun_row_impact: Some(serde_json::json!({"affectedRows": 100})),
            second_gate_passed: Some(true),
            written_rows: Some(100),
            reconciliation: None,
            dag_state: None,
            source_ref: Some(serde_json::json!({"kind": "extractionBatch"})),
        };
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "tr-2").await.expect("get").expect("present");
        assert_eq!(fetched.phase, TaskRunPhase::Deliverable);
        assert_eq!(fetched.written_rows, Some(100));
        assert!(fetched.second_gate_passed.unwrap());

        // Update status without clobbering deliverable artifacts.
        update_status(
            &pool,
            "tr-2",
            TaskRunStatus::Cancelled,
            Some("2026-12-01T00:20:00Z"),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .expect("update");
        let after = get(&pool, "tr-2").await.expect("get").expect("present");
        assert_eq!(after.status, TaskRunStatus::Cancelled);
        // Artifacts preserved by COALESCE.
        assert_eq!(after.written_rows, Some(100));
        assert!(after.second_gate_passed.unwrap());
    }

    #[tokio::test]
    async fn runnable_guards_reject_a_stale_description_revision() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        crate::insert_task(
            &pool,
            &crate::TaskRow {
                task_id: String::from("task-runnable"),
                name: String::from("Runnable"),
                command: String::new(),
                network: String::from("disabled"),
                origin_run_id: String::new(),
                provenance: None,
                description: String::from("Current intent"),
                description_revision: 0,
                dag: Some(serde_json::json!({"nodes": [], "edges": []})),
                dag_description_revision: Some(0),
                status: String::from("deliverable"),
                pinned: false,
                created_at: String::from("2026-12-09T00:00:00Z"),
            },
        )
        .await
        .expect("insert task");
        let row = TaskRunRow {
            task_run_id: String::from("run-runnable"),
            task_id: Some(String::from("task-runnable")),
            phase: TaskRunPhase::Deliverable,
            status: TaskRunStatus::AwaitingConfirmation,
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: String::from("2026-12-09T00:00:00Z"),
            finished_at: None,
            error_code: None,
            plan: None,
            approved_row_impact: None,
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            dag_state: None,
            source_ref: None,
        };
        let expected_dag_hash = crate::dag_hash(Some(&serde_json::json!({
            "nodes": [],
            "edges": []
        })))
        .expect("DAG hash");
        let mut wrong_graph = row.clone();
        wrong_graph.task_run_id = String::from("run-wrong-graph");
        insert_deliverable(&pool, &wrong_graph, &"0".repeat(64))
            .await
            .expect_err("a different graph cannot create a run");
        insert_deliverable(&pool, &row, &expected_dag_hash)
            .await
            .expect("runnable run can be inserted");
        ensure_runnable_run(&pool, "run-runnable")
            .await
            .expect("preview remains runnable");
        mark_runnable_running(&pool, "run-runnable")
            .await
            .expect("execute can claim runnable run");

        assert!(
            crate::update_task_description(&pool, "task-runnable", "Changed intent", 0)
                .await
                .expect("change description")
        );
        let stale = ensure_runnable_run(&pool, "run-runnable")
            .await
            .expect_err("stale preview cannot resume");
        assert!(matches!(stale, DbError::Conflict(_)));
        let stale = mark_runnable_running(&pool, "run-runnable")
            .await
            .expect_err("stale execute cannot be claimed");
        assert!(matches!(stale, DbError::Conflict(_)));
        let mut second = row.clone();
        second.task_run_id = String::from("run-stale");
        let stale = insert_deliverable(&pool, &second, &expected_dag_hash)
            .await
            .expect_err("stale task cannot create a run");
        assert!(matches!(stale, DbError::Conflict(_)));
    }

    #[tokio::test]
    async fn unknown_persisted_phase_or_status_is_a_decode_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        for (task_run_id, phase, status, column) in [
            ("bad-phase", "future-phase", "ready", "task_run.phase"),
            (
                "bad-status",
                "deliverable",
                "future-status",
                "task_run.status",
            ),
        ] {
            sqlx::query(
                "INSERT INTO task_run
                    (task_run_id, task_id, phase, status, initiated_by, started_at)
                 VALUES (?, NULL, ?, ?, '{}', '2026-12-01T00:00:00Z')",
            )
            .bind(task_run_id)
            .bind(phase)
            .bind(status)
            .execute(&pool)
            .await
            .expect("insert invalid stored value");

            let error = get(&pool, task_run_id)
                .await
                .expect_err("invalid stored value must fail decoding");
            assert!(
                matches!(&error, DbError::Decode(message) if message.contains(column)),
                "unexpected error: {error}"
            );
        }
    }
}
