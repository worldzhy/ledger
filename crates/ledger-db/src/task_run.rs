//! task_run persistence (2026-12-01 design finalization).
//!
//! Merges the former `analysis_run` and `deliver_run` tables into one row per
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
//! Deliverable-only columns (`plan`, `approved_row_impact`, …) are NULL on
//! exploring rows; exploring-only columns (`result_ref`, `evidence_ref`, …)
//! are NULL on deliverable rows.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// `task_run.phase`: whether this run is exploring or delivering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskRunPhase {
    Exploring,
    Deliverable,
}

impl TaskRunPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskRunPhase::Exploring => "exploring",
            TaskRunPhase::Deliverable => "deliverable",
        }
    }
}

/// One row of the `task_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunRow {
    pub task_run_id: String,
    /// The task this run belongs to; `None` while an exploring run is not yet
    /// tied to a finalized task row.
    pub task_id: Option<String>,
    /// `exploring` or `deliverable`.
    pub phase: String,
    pub status: String,
    // Generic run audit.
    pub inputs: Option<Value>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_code: Option<String>,
    // Exploring artifacts.
    pub flow_name: Option<String>,
    pub script_hash: Option<String>,
    pub param_hash: Option<String>,
    pub requires_review: Option<bool>,
    pub result_ref: Option<String>,
    pub result_hash: Option<String>,
    pub schema: Option<Value>,
    pub row_count: Option<i64>,
    pub semantic_hash: Option<String>,
    pub evidence_ref: Option<String>,
    pub evidence_hash: Option<String>,
    pub review_counts: Option<Value>,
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
    /// The frozen source (DataSetRef) this deliver writes from.
    pub source_ref: Option<Value>,
}

const SELECT_COLS: &str = concat!(
    "task_run_id, task_id, phase, status, ",
    "inputs, initiated_by, retry_of, started_at, finished_at, error_code, ",
    "flow_name, script_hash, param_hash, requires_review, result_ref, result_hash, schema, row_count, semantic_hash, evidence_ref, evidence_hash, review_counts, ",
    "plan, approved_row_impact, rerun_row_impact, second_gate_passed, written_rows, reconciliation, dag_state, source_ref"
);

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<TaskRunRow> {
    Ok(TaskRunRow {
        task_run_id: r.try_get("task_run_id")?,
        task_id: r.try_get("task_id")?,
        phase: r.try_get("phase")?,
        status: r.try_get("status")?,
        inputs: r.try_get("inputs")?,
        initiated_by: r.try_get("initiated_by")?,
        retry_of: r.try_get("retry_of")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
        error_code: r.try_get("error_code")?,
        flow_name: r.try_get("flow_name")?,
        script_hash: r.try_get("script_hash")?,
        param_hash: r.try_get("param_hash")?,
        requires_review: r.try_get("requires_review")?,
        result_ref: r.try_get("result_ref")?,
        result_hash: r.try_get("result_hash")?,
        schema: r.try_get("schema")?,
        row_count: r.try_get("row_count")?,
        semantic_hash: r.try_get("semantic_hash")?,
        evidence_ref: r.try_get("evidence_ref")?,
        evidence_hash: r.try_get("evidence_hash")?,
        review_counts: r.try_get("review_counts")?,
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
    sqlx::query(&format!(
        "INSERT INTO task_run ({SELECT_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))
    .bind(&row.task_run_id)
    .bind(&row.task_id)
    .bind(&row.phase)
    .bind(&row.status)
    .bind(&row.inputs)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .bind(&row.error_code)
    .bind(&row.flow_name)
    .bind(&row.script_hash)
    .bind(&row.param_hash)
    .bind(row.requires_review)
    .bind(&row.result_ref)
    .bind(&row.result_hash)
    .bind(&row.schema)
    .bind(&row.row_count)
    .bind(&row.semantic_hash)
    .bind(&row.evidence_ref)
    .bind(&row.evidence_hash)
    .bind(&row.review_counts)
    .bind(&row.plan)
    .bind(&row.approved_row_impact)
    .bind(&row.rerun_row_impact)
    .bind(row.second_gate_passed)
    .bind(&row.written_rows)
    .bind(&row.reconciliation)
    .bind(&row.dag_state)
    .bind(&row.source_ref)
    .execute(pool)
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
    Ok(row.as_ref().map(row_from).transpose()?)
}

/// Lists task_run rows by phase, newest first. Used by the approval card to
/// find deliverable runs awaiting confirmation.
pub async fn list_by_phase(
    pool: &SqlitePool,
    phase: &str,
    limit: usize,
) -> Result<Vec<TaskRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run WHERE phase = ? ORDER BY started_at DESC LIMIT ?"
    ))
    .bind(phase)
    .bind(limit as i64)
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
    status: &str,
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
    .bind(status)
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

/// Updates review-related fields on an existing exploring-phase task_run.
/// Mirrors the legacy `analysis_run.update_review` behaviour after the merge.
pub async fn update_review(
    pool: &SqlitePool,
    task_run_id: &str,
    review_counts: Option<&Value>,
    row_count: Option<u64>,
    result_hash: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_run
         SET review_counts = ?, row_count = ?, result_hash = ?
         WHERE task_run_id = ?",
    )
    .bind(review_counts)
    .bind(row_count.map(|n| n as i64))
    .bind(result_hash)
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
            "INSERT INTO task (task_id, name, command, network, origin_run_id, analysis_spec, created_at, status)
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
            phase: "exploring".to_string(),
            status: "ready".to_string(),
            inputs: Some(serde_json::json!([])),
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: "2026-12-01T00:00:00Z".to_string(),
            finished_at: Some("2026-12-01T00:05:00Z".to_string()),
            error_code: None,
            flow_name: Some("sales-daily".to_string()),
            script_hash: Some("b".repeat(64)),
            param_hash: Some("c".repeat(64)),
            requires_review: Some(false),
            result_ref: Some("result.parquet".to_string()),
            result_hash: None,
            schema: None,
            row_count: Some(50),
            semantic_hash: None,
            evidence_ref: None,
            evidence_hash: None,
            review_counts: None,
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
        assert_eq!(fetched.phase, "exploring");
        assert_eq!(fetched.status, "ready");
        assert_eq!(fetched.row_count, Some(50));

        let list = list_by_phase(&pool, "exploring", 10).await.expect("list");
        assert_eq!(list.len(), 1);
    }

    #[tokio::test]
    async fn deliverable_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        sqlx::query(
            "INSERT INTO task (task_id, name, command, network, origin_run_id, analysis_spec, created_at, status)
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
            phase: "deliverable".to_string(),
            status: "completed".to_string(),
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: "2026-12-01T00:10:00Z".to_string(),
            finished_at: Some("2026-12-01T00:15:00Z".to_string()),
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
        assert_eq!(fetched.phase, "deliverable");
        assert_eq!(fetched.written_rows, Some(100));
        assert!(fetched.second_gate_passed.unwrap());

        // Update status without clobbering deliverable artifacts.
        update_status(
            &pool,
            "tr-2",
            "cancelled",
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
        assert_eq!(after.status, "cancelled");
        // Artifacts preserved by COALESCE.
        assert_eq!(after.written_rows, Some(100));
        assert!(after.second_gate_passed.unwrap());
    }
}
