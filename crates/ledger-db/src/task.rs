//! Task persistence (ADR-029).
//!
//! Task state machine (2026-12-01 finalization):
//! - `exploring` (default): DAG not finalized; session is exploring candidate
//!   DAGs with dry-run previews.
//! - `deliverable`: DAG is finalized; the task can be re-run for real
//!   write-back any number of times.
//! - `archived`: user explicitly archived; history is kept.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `task` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRow {
    pub task_id: String,
    pub name: String,
    pub command: String,
    pub network: String,
    pub origin_run_id: String,
    pub provenance: Option<Value>,
    /// The single finalized DAG `{nodes, edges}`; `None` while the task is
    /// still exploring candidate DAGs in-session (user must select exactly one).
    pub dag: Option<Value>,
    pub status: String,
    pub pinned: bool,
    pub created_at: String,
}

/// Inserts a task row. Defaults `status` to `exploring`.
pub async fn insert(pool: &SqlitePool, row: &TaskRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO task (task_id, name, command, network, origin_run_id, provenance, dag, status, pinned, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.task_id)
    .bind(&row.name)
    .bind(&row.command)
    .bind(&row.network)
    .bind(&row.origin_run_id)
    .bind(&row.provenance)
    .bind(&row.dag)
    .bind(&row.status)
    .bind(row.pinned)
    .bind(&row.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches one task row by id.
pub async fn get(pool: &SqlitePool, task_id: &str) -> Result<Option<TaskRow>> {
    let row = sqlx::query(
        "SELECT task_id, name, command, network, origin_run_id, provenance, dag, status, pinned, created_at
         FROM task WHERE task_id = ?",
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some(r) => Some(TaskRow {
            task_id: r.try_get("task_id")?,
            name: r.try_get("name")?,
            command: r.try_get("command")?,
            network: r.try_get("network")?,
            origin_run_id: r.try_get("origin_run_id")?,
            provenance: r.try_get("provenance")?,
            dag: r.try_get("dag")?,
            status: r.try_get("status")?,
            pinned: r.try_get("pinned")?,
            created_at: r.try_get("created_at")?,
        }),
        None => None,
    })
}

/// Lists all task rows, ordered by created_at.
pub async fn list(pool: &SqlitePool) -> Result<Vec<TaskRow>> {
    let rows = sqlx::query(
        "SELECT task_id, name, command, network, origin_run_id, provenance, dag, status, pinned, created_at
         FROM task ORDER BY created_at",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(TaskRow {
            task_id: r.try_get("task_id")?,
            name: r.try_get("name")?,
            command: r.try_get("command")?,
            network: r.try_get("network")?,
            origin_run_id: r.try_get("origin_run_id")?,
            provenance: r.try_get("provenance")?,
            dag: r.try_get("dag")?,
            status: r.try_get("status")?,
            pinned: r.try_get("pinned")?,
            created_at: r.try_get("created_at")?,
        });
    }
    Ok(out)
}

/// Writes the single finalized DAG `{nodes, edges}` to the task. Called when
/// the user selects exactly one candidate DAG; the caller separately drives
/// the `exploring -> deliverable` status transition.
pub async fn update_dag(pool: &SqlitePool, task_id: &str, dag: Value) -> Result<()> {
    sqlx::query("UPDATE task SET dag = ? WHERE task_id = ?")
        .bind(&dag)
        .bind(task_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Updates the task's status (exploring -> deliverable -> archived).
pub async fn update_status(pool: &SqlitePool, task_id: &str, status: &str) -> Result<()> {
    sqlx::query(
        "UPDATE task SET status = ?, pinned = CASE WHEN ? = 'archived' THEN 0 ELSE pinned END WHERE task_id = ?",
    )
    .bind(status)
    .bind(status)
    .bind(task_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets the task's pinned flag independently of its lifecycle status.
pub async fn set_pinned(pool: &SqlitePool, task_id: &str, pinned: bool) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE task SET pinned = ? WHERE task_id = ? AND (status != 'archived' OR ? = 0)",
    )
    .bind(pinned)
    .bind(task_id)
    .bind(pinned)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Freezes the finalized DAG and completes the exploring -> deliverable
/// transition in one transaction.
pub async fn finalize(pool: &SqlitePool, task_id: &str, dag: Value) -> Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE task SET dag = ? WHERE task_id = ?")
        .bind(&dag)
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE task SET status = 'deliverable' WHERE task_id = ?")
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Legal status transitions for the task state machine (ADR-028):
/// `exploring -> deliverable`, `exploring -> archived`,
/// `deliverable -> archived`. Everything else (including same-state and any
/// reverse move) is rejected. Pure helper so it stays unit-testable in
/// isolation; the command layer calls it before touching the DB.
pub fn can_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("exploring", "deliverable") | ("exploring", "archived") | ("deliverable", "archived")
    )
}

/// Deletes one task row by id. Returns true if a row was deleted.
pub async fn delete(pool: &SqlitePool, task_id: &str) -> Result<bool> {
    let result = sqlx::query("DELETE FROM task WHERE task_id = ?")
        .bind(task_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_state_machine() {
        // Legal transitions.
        assert!(can_transition("exploring", "deliverable"));
        assert!(can_transition("deliverable", "archived"));
        assert!(can_transition("exploring", "archived"));
        // Illegal transitions.
        assert!(!can_transition("deliverable", "exploring"));
        assert!(!can_transition("archived", "exploring"));
        assert!(!can_transition("archived", "deliverable"));
        // No-op same-state moves are not transitions.
        assert!(!can_transition("exploring", "exploring"));
        assert!(!can_transition("deliverable", "deliverable"));
        // Unknown statuses never match.
        assert!(!can_transition("exploring", "bogus"));
        assert!(!can_transition("bogus", "deliverable"));
    }

    #[tokio::test]
    async fn task_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = TaskRow {
            task_id: "task-001".to_string(),
            name: "monthly".to_string(),
            command: "python3 report.py".to_string(),
            network: "disabled".to_string(),
            origin_run_id: "run-001".to_string(),
            provenance: None,
            dag: None,
            status: "exploring".to_string(),
            pinned: false,
            created_at: "2026-12-01T00:00:00Z".to_string(),
        };
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "task-001").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.command, "python3 report.py");
        assert_eq!(fetched.status, "exploring");
        assert!(!fetched.pinned);

        assert!(set_pinned(&pool, "task-001", true).await.expect("pin"));
        assert!(set_pinned(&pool, "task-001", true)
            .await
            .expect("idempotent pin"));
        assert!(!set_pinned(&pool, "missing", true)
            .await
            .expect("missing task"));

        pool.close().await;
        let pool = crate::open(dir.path()).await.expect("reopen");
        let pinned = get(&pool, "task-001").await.expect("get").expect("present");
        assert!(pinned.pinned, "pinned must survive reopening the database");

        update_status(&pool, "task-001", "deliverable")
            .await
            .expect("update status");
        update_status(&pool, "task-001", "archived")
            .await
            .expect("archive");
        let after = get(&pool, "task-001").await.expect("get").expect("present");
        assert_eq!(after.status, "archived");
        assert!(!after.pinned, "archiving must clear pinned atomically");
        assert!(!set_pinned(&pool, "task-001", true)
            .await
            .expect("reject archived pin"));

        let all = list(&pool).await.expect("list");
        assert_eq!(all.len(), 1);

        let deleted = delete(&pool, "task-001").await.expect("delete");
        assert!(deleted);
        let all2 = list(&pool).await.expect("list after delete");
        assert!(all2.is_empty());
    }

    #[tokio::test]
    async fn finalize_rolls_back_dag_when_status_update_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        insert(
            &pool,
            &TaskRow {
                task_id: "task-atomic".to_string(),
                name: "monthly".to_string(),
                command: "python3 report.py".to_string(),
                network: "disabled".to_string(),
                origin_run_id: "run-001".to_string(),
                provenance: None,
                dag: None,
                status: "exploring".to_string(),
                pinned: false,
                created_at: "2026-12-01T00:00:00Z".to_string(),
            },
        )
        .await
        .expect("insert");
        sqlx::query(
            "CREATE TRIGGER reject_deliverable_status
             BEFORE UPDATE OF status ON task
             WHEN NEW.status = 'deliverable'
             BEGIN
                 SELECT RAISE(ABORT, 'forced status failure');
             END",
        )
        .execute(&pool)
        .await
        .expect("create failure trigger");

        let error = finalize(
            &pool,
            "task-atomic",
            serde_json::json!({"nodes": [], "edges": []}),
        )
        .await
        .expect_err("status update must fail");
        assert!(error.to_string().contains("forced status failure"));

        let after = get(&pool, "task-atomic")
            .await
            .expect("get")
            .expect("task row");
        assert_eq!(after.status, "exploring");
        assert_eq!(
            after.dag, None,
            "the DAG write must roll back with the status"
        );
    }
}
