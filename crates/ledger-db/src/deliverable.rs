//! task_run_deliverable persistence: one row per load node of a run.
//!
//! A deliverable task_run is the whole DAG; every load node inside it is an
//! independent sink with its own plan, dry-run measurement, approval, written
//! row count and reconciliation. Plans are never merged across sinks, so a
//! retry re-runs only the sinks that failed and keeps the ones that passed.
//!
//! The run's own status is an aggregate of its sinks (`failed` when any sink
//! failed, `completed` when every sink completed, otherwise awaiting or
//! running) — the application layer folds them; this module only stores rows.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// Dry run measured the sink; the user has not approved it yet.
pub const AWAITING_CONFIRMATION: &str = "awaiting_confirmation";
/// The user approved this sink's plan and row impact.
pub const APPROVED: &str = "approved";
/// The execute pass is writing this sink.
pub const RUNNING: &str = "running";
/// Written and reconciled.
pub const COMPLETED: &str = "completed";
/// The dry run or the write failed; re-preview to retry.
pub const FAILED: &str = "failed";
/// The run was discarded.
pub const CANCELLED: &str = "cancelled";

/// One row of the `task_run_deliverable` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverableRow {
    pub task_run_id: String,
    /// The load node this deliverable belongs to.
    pub node_id: String,
    pub status: String,
    /// JSON [`ledger_types::DeliverPlan`]; never merged across sinks.
    pub plan: Value,
    /// Project-relative parquet path the write reads from.
    pub rows_path: Option<String>,
    pub approved_row_impact: Option<Value>,
    pub rerun_row_impact: Option<Value>,
    pub second_gate_passed: Option<bool>,
    pub written_rows: Option<i64>,
    pub reconciliation: Option<Value>,
    pub error_code: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

const SELECT_COLS: &str = concat!(
    "task_run_id, node_id, status, plan, rows_path, ",
    "approved_row_impact, rerun_row_impact, second_gate_passed, written_rows, ",
    "reconciliation, error_code, started_at, finished_at"
);

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<DeliverableRow> {
    Ok(DeliverableRow {
        task_run_id: r.try_get("task_run_id")?,
        node_id: r.try_get("node_id")?,
        status: r.try_get("status")?,
        plan: r.try_get("plan")?,
        rows_path: r.try_get("rows_path")?,
        approved_row_impact: r.try_get("approved_row_impact")?,
        rerun_row_impact: r.try_get("rerun_row_impact")?,
        second_gate_passed: r.try_get("second_gate_passed")?,
        written_rows: r.try_get("written_rows")?,
        reconciliation: r.try_get("reconciliation")?,
        error_code: r.try_get("error_code")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

/// Records a dry-run measurement for one sink, replacing any earlier one.
///
/// Execute-time artifacts (`written_rows`, `rerun_row_impact`, reconciliation)
/// are cleared: a re-measured sink has not been written again yet.
#[allow(clippy::too_many_arguments)]
pub async fn record_measurement(
    pool: &SqlitePool,
    task_run_id: &str,
    node_id: &str,
    plan: &Value,
    rows_path: Option<&str>,
    approved_row_impact: Option<&Value>,
    status: &str,
    error_code: Option<&str>,
    started_at: &str,
    finished_at: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO task_run_deliverable
            (task_run_id, node_id, status, plan, rows_path, approved_row_impact,
             rerun_row_impact, second_gate_passed, written_rows, reconciliation,
             error_code, started_at, finished_at)
         VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, NULL, NULL, ?, ?, ?)
         ON CONFLICT(task_run_id, node_id) DO UPDATE SET
            status = excluded.status,
            plan = excluded.plan,
            rows_path = excluded.rows_path,
            approved_row_impact = excluded.approved_row_impact,
            rerun_row_impact = NULL,
            second_gate_passed = NULL,
            written_rows = NULL,
            reconciliation = NULL,
            error_code = excluded.error_code,
            finished_at = excluded.finished_at",
    )
    .bind(task_run_id)
    .bind(node_id)
    .bind(status)
    .bind(plan)
    .bind(rows_path)
    .bind(approved_row_impact)
    .bind(error_code)
    .bind(started_at)
    .bind(finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persists the user's approval for one sink.
///
/// Only an `awaiting_confirmation` sink can be approved; the affected-row count
/// lets the caller fail closed when the sink was already approved, cancelled or
/// completed. Returns `true` when a row changed.
pub async fn approve(
    pool: &SqlitePool,
    task_run_id: &str,
    node_id: &str,
    plan: &Value,
    approved_row_impact: &Value,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE task_run_deliverable
         SET plan = ?, approved_row_impact = ?, status = ?
         WHERE task_run_id = ? AND node_id = ? AND status = ?",
    )
    .bind(plan)
    .bind(approved_row_impact)
    .bind(APPROVED)
    .bind(task_run_id)
    .bind(node_id)
    .bind(AWAITING_CONFIRMATION)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Moves a sink to `running` / `failed` / `cancelled` without touching its
/// measurement. `error_code` and `finished_at` are only written when given.
pub async fn mark_status(
    pool: &SqlitePool,
    task_run_id: &str,
    node_id: &str,
    status: &str,
    error_code: Option<&str>,
    finished_at: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_run_deliverable
         SET status = ?, error_code = COALESCE(?, error_code), finished_at = COALESCE(?, finished_at)
         WHERE task_run_id = ? AND node_id = ?",
    )
    .bind(status)
    .bind(error_code)
    .bind(finished_at)
    .bind(task_run_id)
    .bind(node_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Stamps a sink that finished writing: `completed`, the second gate's rerun
/// measurement, the written row count and the post-execution reconciliation.
#[allow(clippy::too_many_arguments)]
pub async fn stamp_executed(
    pool: &SqlitePool,
    task_run_id: &str,
    node_id: &str,
    written_rows: i64,
    approved_row_impact: &Value,
    rerun_row_impact: Option<&Value>,
    reconciliation: Option<&Value>,
    finished_at: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_run_deliverable
         SET status = ?, written_rows = ?, approved_row_impact = ?,
             rerun_row_impact = ?, second_gate_passed = 1,
             reconciliation = ?, error_code = NULL, finished_at = ?
         WHERE task_run_id = ? AND node_id = ?",
    )
    .bind(COMPLETED)
    .bind(written_rows)
    .bind(approved_row_impact)
    .bind(rerun_row_impact)
    .bind(reconciliation)
    .bind(finished_at)
    .bind(task_run_id)
    .bind(node_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches one sink, or `None` when the run never measured that node.
pub async fn get(
    pool: &SqlitePool,
    task_run_id: &str,
    node_id: &str,
) -> Result<Option<DeliverableRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run_deliverable WHERE task_run_id = ? AND node_id = ?"
    ))
    .bind(task_run_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_from).transpose()
}

/// Every sink of one run, in the order the run measured them.
pub async fn list_by_run(pool: &SqlitePool, task_run_id: &str) -> Result<Vec<DeliverableRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM task_run_deliverable WHERE task_run_id = ? ORDER BY rowid"
    ))
    .bind(task_run_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Every sink of several runs, so a run list renders without an N+1 query.
pub async fn list_for_runs(
    pool: &SqlitePool,
    task_run_ids: &[String],
) -> Result<Vec<DeliverableRow>> {
    if task_run_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", task_run_ids.len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT {SELECT_COLS} FROM task_run_deliverable WHERE task_run_id IN ({placeholders}) ORDER BY rowid"
    );
    let mut query = sqlx::query(&sql);
    for id in task_run_ids {
        query = query.bind(id);
    }
    let rows = query.fetch_all(pool).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Marks every sink that is not finished as `cancelled`. Completed sinks keep
/// their result: cancelling a run must not rewrite history.
pub async fn cancel_pending(pool: &SqlitePool, task_run_id: &str, finished_at: &str) -> Result<()> {
    sqlx::query(
        "UPDATE task_run_deliverable
         SET status = ?, finished_at = COALESCE(finished_at, ?)
         WHERE task_run_id = ? AND status NOT IN (?)",
    )
    .bind(CANCELLED)
    .bind(finished_at)
    .bind(task_run_id)
    .bind(COMPLETED)
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes every sink of a run (retention).
pub async fn delete_by_run(pool: &SqlitePool, task_run_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM task_run_deliverable WHERE task_run_id = ?")
        .bind(task_run_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn seed_run(pool: &SqlitePool, task_run_id: &str) {
        sqlx::query(
            "INSERT INTO task_run (task_run_id, task_id, phase, status, initiated_by, started_at)
             VALUES (?, NULL, 'deliverable', 'awaiting_confirmation', '{}', '2026-12-01T00:00:00Z')",
        )
        .bind(task_run_id)
        .execute(pool)
        .await
        .expect("seed task_run");
    }

    fn plan(table: &str) -> Value {
        serde_json::json!({"connectionId": "conn", "targetTable": table, "strategy": "updateListed"})
    }

    #[tokio::test]
    async fn measurement_approval_and_execution_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        seed_run(&pool, "run-1").await;

        let impact = serde_json::json!({"affectedRows": 7});
        record_measurement(
            &pool,
            "run-1",
            "load-1",
            &plan("public.a"),
            Some("tmp/a.parquet"),
            Some(&impact),
            AWAITING_CONFIRMATION,
            None,
            "2026-12-01T00:00:00Z",
            None,
        )
        .await
        .expect("measure");
        record_measurement(
            &pool,
            "run-1",
            "load-2",
            &plan("public.b"),
            Some("tmp/b.parquet"),
            None,
            FAILED,
            Some("dry run failed"),
            "2026-12-01T00:00:00Z",
            Some("2026-12-01T00:00:01Z"),
        )
        .await
        .expect("measure failed sink");

        let rows = list_by_run(&pool, "run-1").await.expect("list");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].status, AWAITING_CONFIRMATION);
        assert_eq!(rows[1].status, FAILED);
        assert_eq!(rows[1].error_code.as_deref(), Some("dry run failed"));

        assert!(
            approve(&pool, "run-1", "load-1", &plan("public.a"), &impact)
                .await
                .expect("approve")
        );
        // Approving twice is refused: the sink is no longer awaiting.
        assert!(
            !approve(&pool, "run-1", "load-1", &plan("public.a"), &impact)
                .await
                .expect("second approve")
        );

        stamp_executed(
            &pool,
            "run-1",
            "load-1",
            7,
            &impact,
            Some(&impact),
            None,
            "2026-12-01T00:01:00Z",
        )
        .await
        .expect("stamp");
        let done = get(&pool, "run-1", "load-1")
            .await
            .expect("get")
            .expect("present");
        assert_eq!(done.status, COMPLETED);
        assert_eq!(done.written_rows, Some(7));
        assert_eq!(done.second_gate_passed, Some(true));

        cancel_pending(&pool, "run-1", "2026-12-01T00:02:00Z")
            .await
            .expect("cancel pending");
        let rows = list_by_run(&pool, "run-1").await.expect("list");
        // Completed history is preserved; the failed sink becomes cancelled.
        assert_eq!(rows[0].status, COMPLETED);
        assert_eq!(rows[1].status, CANCELLED);
    }

    #[tokio::test]
    async fn list_for_runs_groups_by_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        seed_run(&pool, "run-a").await;
        seed_run(&pool, "run-b").await;
        for run in ["run-a", "run-b"] {
            record_measurement(
                &pool,
                run,
                "load-1",
                &plan("public.a"),
                None,
                None,
                AWAITING_CONFIRMATION,
                None,
                "2026-12-01T00:00:00Z",
                None,
            )
            .await
            .expect("measure");
        }
        let rows = list_for_runs(&pool, &[String::from("run-a"), String::from("run-b")])
            .await
            .expect("list");
        assert_eq!(rows.len(), 2);
        assert!(list_for_runs(&pool, &[]).await.expect("empty").is_empty());
    }
}
