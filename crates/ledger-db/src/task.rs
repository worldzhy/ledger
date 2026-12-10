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
    /// Current Markdown task intent shared by the user and agent.
    pub description: String,
    /// Monotonic intent revision used for optimistic writes and DAG readiness.
    pub description_revision: i64,
    /// The single stored DAG `{nodes, edges}`; `None` before the first finalization.
    pub dag: Option<Value>,
    /// Description revision confirmed with the stored DAG.
    pub dag_description_revision: Option<i64>,
    pub status: String,
    pub pinned: bool,
    pub created_at: String,
}

/// Inserts a task row. Defaults `status` to `exploring`.
pub async fn insert(pool: &SqlitePool, row: &TaskRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO task (task_id, name, command, network, origin_run_id, provenance, description, description_revision, dag, dag_description_revision, status, pinned, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.task_id)
    .bind(&row.name)
    .bind(&row.command)
    .bind(&row.network)
    .bind(&row.origin_run_id)
    .bind(&row.provenance)
    .bind(&row.description)
    .bind(row.description_revision)
    .bind(&row.dag)
    .bind(row.dag_description_revision)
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
        "SELECT task_id, name, command, network, origin_run_id, provenance, description, description_revision, dag, dag_description_revision, status, pinned, created_at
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
            description: r.try_get("description")?,
            description_revision: r.try_get("description_revision")?,
            dag: r.try_get("dag")?,
            dag_description_revision: r.try_get("dag_description_revision")?,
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
        "SELECT task_id, name, command, network, origin_run_id, provenance, description, description_revision, dag, dag_description_revision, status, pinned, created_at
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
            description: r.try_get("description")?,
            description_revision: r.try_get("description_revision")?,
            dag: r.try_get("dag")?,
            dag_description_revision: r.try_get("dag_description_revision")?,
            status: r.try_get("status")?,
            pinned: r.try_get("pinned")?,
            created_at: r.try_get("created_at")?,
        });
    }
    Ok(out)
}

/// Content token used to compare the candidate graph a caller actually saw.
pub fn dag_hash(dag: Option<&Value>) -> Option<String> {
    dag.map(|value| {
        let encoded = serde_json::to_vec(value).expect("JSON values always serialize");
        ledger_types::sha256_hex(&encoded)
    })
}

/// Updates the task's status. Readiness is established only by `finalize` or
/// `confirm_dag`; this operation is limited to lifecycle transitions such as archiving.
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

/// Applies a full-document description write when the caller's revision is current.
/// Any real text change invalidates DAG readiness without changing the stored graph.
pub async fn update_description(
    pool: &SqlitePool,
    task_id: &str,
    description: &str,
    expected_description_revision: i64,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE task
         SET description = ?,
             description_revision = description_revision + 1,
             status = CASE WHEN dag IS NOT NULL THEN 'exploring' ELSE status END
         WHERE task_id = ? AND description_revision = ? AND status != 'archived'",
    )
    .bind(description)
    .bind(task_id)
    .bind(expected_description_revision)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Confirms exactly the stored DAG and description revision the caller saw.
pub async fn confirm_dag(
    pool: &SqlitePool,
    task_id: &str,
    expected_description_revision: i64,
    expected_dag_hash: Option<&str>,
) -> Result<bool> {
    let mut transaction = pool.begin().await?;
    let current = sqlx::query("SELECT dag FROM task WHERE task_id = ?")
        .bind(task_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| crate::error::DbError::NotFound(format!("task `{task_id}` not found")))?;
    let stored_dag: Option<Value> = current.try_get("dag")?;
    if dag_hash(stored_dag.as_ref()).as_deref() != expected_dag_hash {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` DAG changed; reload before confirming it"
        )));
    }
    let result = sqlx::query(
        "UPDATE task
         SET dag_description_revision = description_revision, status = 'deliverable'
         WHERE task_id = ? AND description_revision = ? AND status = 'exploring'
           AND dag IS NOT NULL AND dag IS ?",
    )
    .bind(task_id)
    .bind(expected_description_revision)
    .bind(&stored_dag)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(result.rows_affected() > 0)
}

/// Replaces the candidate DAG using both intent and graph compare-and-set tokens.
pub async fn update_dag(
    pool: &SqlitePool,
    task_id: &str,
    dag: Value,
    expected_description_revision: i64,
    expected_dag_hash: Option<&str>,
) -> Result<()> {
    let mut transaction = pool.begin().await?;
    let current =
        sqlx::query("SELECT dag, description_revision, status FROM task WHERE task_id = ?")
            .bind(task_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or_else(|| {
                crate::error::DbError::NotFound(format!("task `{task_id}` not found"))
            })?;
    let status: String = current.try_get("status")?;
    if status == "archived" {
        return Err(crate::error::DbError::Other(format!(
            "task `{task_id}` is archived and cannot be edited"
        )));
    }
    let revision: i64 = current.try_get("description_revision")?;
    if revision != expected_description_revision {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` description revision changed from {expected_description_revision} to {revision}"
        )));
    }
    let stored_dag: Option<Value> = current.try_get("dag")?;
    if dag_hash(stored_dag.as_ref()).as_deref() != expected_dag_hash {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` DAG changed; reload before replacing it"
        )));
    }
    if stored_dag.as_ref() == Some(&dag) {
        return Ok(());
    }
    ensure_replaceable(&mut transaction, task_id).await?;
    let result = sqlx::query(
        "UPDATE task
         SET dag = ?, dag_description_revision = NULL, status = 'exploring'
         WHERE task_id = ? AND description_revision = ? AND status != 'archived' AND dag IS ?",
    )
    .bind(&dag)
    .bind(task_id)
    .bind(expected_description_revision)
    .bind(&stored_dag)
    .execute(&mut *transaction)
    .await?;
    if result.rows_affected() == 0 {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` changed while updating the DAG"
        )));
    }
    transaction.commit().await?;
    Ok(())
}

async fn ensure_replaceable(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    task_id: &str,
) -> Result<()> {
    let blocking_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM task_run
         WHERE task_id = ?
           AND ((phase = 'deliverable' AND status IN ('running', 'awaiting_confirmation', 'failed'))
                OR (phase = 'exploring' AND status = 'dry_running'))",
    )
    .bind(task_id)
    .fetch_one(&mut **transaction)
    .await?;
    if blocking_runs > 0 {
        return Err(crate::error::DbError::Other(format!(
            "task `{task_id}` has an active or resumable run; cancel it before replacing the DAG"
        )));
    }
    Ok(())
}

/// Freezes a DAG and confirms it for the expected description revision. A
/// different graph cannot replace one that still has active or resumable runs.
pub async fn finalize(
    pool: &SqlitePool,
    task_id: &str,
    dag: Value,
    expected_description_revision: i64,
) -> Result<()> {
    let mut transaction = pool.begin().await?;
    let current =
        sqlx::query("SELECT dag, description_revision, status FROM task WHERE task_id = ?")
            .bind(task_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or_else(|| {
                crate::error::DbError::NotFound(format!("task `{task_id}` not found"))
            })?;
    let status: String = current.try_get("status")?;
    if status != "exploring" {
        return Err(crate::error::DbError::Other(format!(
            "task `{task_id}` is in status `{status}`, not exploring"
        )));
    }
    let revision: i64 = current.try_get("description_revision")?;
    if revision != expected_description_revision {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` description revision changed from {expected_description_revision} to {revision}"
        )));
    }
    let stored_dag: Option<Value> = current.try_get("dag")?;
    if stored_dag.as_ref() != Some(&dag) {
        ensure_replaceable(&mut transaction, task_id).await?;
    }
    let result = sqlx::query(
        "UPDATE task
         SET dag = ?, dag_description_revision = description_revision, status = 'deliverable'
         WHERE task_id = ? AND description_revision = ? AND status = 'exploring' AND dag IS ?",
    )
    .bind(&dag)
    .bind(task_id)
    .bind(expected_description_revision)
    .bind(&stored_dag)
    .execute(&mut *transaction)
    .await?;
    if result.rows_affected() == 0 {
        return Err(crate::error::DbError::Conflict(format!(
            "task `{task_id}` changed while finalizing the DAG"
        )));
    }
    transaction.commit().await?;
    Ok(())
}

/// Legal generic status transitions. `deliverable` is reached only through
/// DAG finalization or confirmation, never through this generic operation.
pub fn can_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("exploring", "archived") | ("deliverable", "archived")
    )
}

/// Deletes one task and its dependent run history. Returns true if a task was deleted.
pub async fn delete(pool: &SqlitePool, task_id: &str) -> Result<bool> {
    let mut transaction = pool.begin().await?;
    for table in ["backup", "task_run_deliverable"] {
        sqlx::query(&format!(
            "DELETE FROM {table} WHERE task_run_id IN (SELECT task_run_id FROM task_run WHERE task_id = ?)"
        ))
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
    }
    sqlx::query("DELETE FROM task_run WHERE task_id = ?")
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
    let result = sqlx::query("DELETE FROM task WHERE task_id = ?")
        .bind(task_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_state_machine() {
        // Legal transitions.
        assert!(!can_transition("exploring", "deliverable"));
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
    async fn candidate_dag_writes_and_confirmation_use_graph_cas() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        insert(
            &pool,
            &TaskRow {
                task_id: String::from("task-dag"),
                name: String::from("DAG"),
                command: String::new(),
                network: String::from("disabled"),
                origin_run_id: String::new(),
                provenance: None,
                description: String::from("Goal"),
                description_revision: 0,
                dag: None,
                dag_description_revision: None,
                status: String::from("exploring"),
                pinned: false,
                created_at: String::from("2026-12-10T00:00:00Z"),
            },
        )
        .await
        .expect("insert task");
        let graph_a = serde_json::json!({"nodes": [], "edges": []});
        let graph_b = serde_json::json!({"nodes": [{"id": "changed"}], "edges": []});
        update_dag(&pool, "task-dag", graph_a.clone(), 0, None)
            .await
            .expect("initial candidate");
        let hash_a = dag_hash(Some(&graph_a)).expect("hash A");
        update_dag(&pool, "task-dag", graph_a.clone(), 0, Some(&hash_a))
            .await
            .expect("same graph is a no-op");
        let stale = update_dag(&pool, "task-dag", graph_b.clone(), 0, Some(&"0".repeat(64)))
            .await
            .expect_err("stale graph hash");
        assert!(matches!(stale, crate::error::DbError::Conflict(_)));
        update_dag(&pool, "task-dag", graph_b.clone(), 0, Some(&hash_a))
            .await
            .expect("replace candidate");
        let hash_b = dag_hash(Some(&graph_b)).expect("hash B");
        let stale = confirm_dag(&pool, "task-dag", 0, Some(&hash_a))
            .await
            .expect_err("cannot confirm the superseded graph");
        assert!(matches!(stale, crate::error::DbError::Conflict(_)));
        assert!(confirm_dag(&pool, "task-dag", 0, Some(&hash_b))
            .await
            .expect("confirm current graph"));

        sqlx::query(
            "INSERT INTO task_run (task_run_id, task_id, phase, status, initiated_by, started_at)
             VALUES ('run-active', 'task-dag', 'deliverable', 'running', '{}', '2026-12-10T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("active run");
        update_dag(&pool, "task-dag", graph_b.clone(), 0, Some(&hash_b))
            .await
            .expect("same graph remains a no-op with an active run");
        let unchanged = get(&pool, "task-dag")
            .await
            .expect("read unchanged task")
            .expect("task present");
        assert_eq!(unchanged.status, "deliverable");
        assert_eq!(unchanged.dag_description_revision, Some(0));
        update_dag(&pool, "task-dag", graph_a, 0, Some(&hash_b))
            .await
            .expect_err("active run blocks graph replacement");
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
            description: String::from("# Objective\nMonthly report"),
            description_revision: 0,
            dag: None,
            dag_description_revision: None,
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

        update_status(&pool, "task-001", "archived")
            .await
            .expect("archive");
        let after = get(&pool, "task-001").await.expect("get").expect("present");
        assert_eq!(after.status, "archived");
        assert!(!after.pinned, "archiving must clear pinned atomically");
        assert!(!set_pinned(&pool, "task-001", true)
            .await
            .expect("reject archived pin"));

        sqlx::query(
            "INSERT INTO task_run (task_run_id, task_id, phase, status, initiated_by, started_at)
             VALUES ('run-001', 'task-001', 'deliverable', 'completed', '{}', '2026-12-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("insert run");
        sqlx::query(
            "INSERT INTO task_run_deliverable
             (task_run_id, node_id, status, plan, started_at)
             VALUES ('run-001', 'load-001', 'completed', '{}', '2026-12-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("insert deliverable");
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, created_at)
             VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, '2026-12-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("insert parquet");
        sqlx::query(
            "INSERT INTO backup
             (backup_id, file_hash, task_run_id, target_table, started_at, finished_at)
             VALUES ('backup-001', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'run-001', 'accounts', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("insert backup");

        let all = list(&pool).await.expect("list");
        assert_eq!(all.len(), 1);

        let deleted = delete(&pool, "task-001").await.expect("delete");
        assert!(deleted);
        let all2 = list(&pool).await.expect("list after delete");
        assert!(all2.is_empty());
        for table in ["task_run", "task_run_deliverable", "backup"] {
            let remaining: i64 = sqlx::query_scalar(&format!(
                "SELECT COUNT(*) FROM {table} WHERE task_run_id = 'run-001'"
            ))
            .fetch_one(&pool)
            .await
            .expect("count dependent rows");
            assert_eq!(remaining, 0, "{table} rows must be deleted with the task");
        }
    }

    #[tokio::test]
    async fn active_or_resumable_runs_block_only_graph_replacement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let original = serde_json::json!({"nodes": ["original"], "edges": []});
        let replacement = serde_json::json!({"nodes": ["replacement"], "edges": []});
        for (index, run_status) in ["running", "awaiting_confirmation", "failed"]
            .into_iter()
            .enumerate()
        {
            let task_id = format!("task-blocked-{index}");
            insert(
                &pool,
                &TaskRow {
                    task_id: task_id.clone(),
                    name: String::from("Blocked"),
                    command: String::new(),
                    network: String::from("disabled"),
                    origin_run_id: String::new(),
                    provenance: None,
                    description: String::from("Original"),
                    description_revision: 0,
                    dag: Some(original.clone()),
                    dag_description_revision: Some(0),
                    status: String::from("deliverable"),
                    pinned: false,
                    created_at: String::from("2026-12-09T00:00:00Z"),
                },
            )
            .await
            .expect("insert task");
            sqlx::query(
                "INSERT INTO task_run
                 (task_run_id, task_id, phase, status, initiated_by, started_at)
                 VALUES (?, ?, 'deliverable', ?, '{\"kind\":\"user\"}', '2026-12-09T00:00:00Z')",
            )
            .bind(format!("run-{index}"))
            .bind(&task_id)
            .bind(run_status)
            .execute(&pool)
            .await
            .expect("insert run");
            assert!(update_description(&pool, &task_id, "Changed", 0)
                .await
                .expect("change description"));
            let error = finalize(&pool, &task_id, replacement.clone(), 1)
                .await
                .expect_err("active run blocks a different graph");
            assert!(error.to_string().contains("active or resumable run"));
            finalize(&pool, &task_id, original.clone(), 1)
                .await
                .expect("same graph can be reconfirmed");
            let task = get(&pool, &task_id).await.expect("get").expect("task");
            assert_eq!(task.status, "deliverable");
            assert_eq!(task.dag_description_revision, Some(1));
        }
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
                description: String::new(),
                description_revision: 0,
                dag: None,
                dag_description_revision: None,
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
            0,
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
