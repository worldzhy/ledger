//! Repeatable task persistence (ADR-029).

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
    pub analysis_spec: Option<Value>,
    pub created_at: String,
}

/// Inserts a task row.
pub async fn insert(pool: &SqlitePool, row: &TaskRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO task (task_id, name, command, network, origin_run_id, analysis_spec, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.task_id)
    .bind(&row.name)
    .bind(&row.command)
    .bind(&row.network)
    .bind(&row.origin_run_id)
    .bind(&row.analysis_spec)
    .bind(&row.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches one task row by id.
pub async fn get(pool: &SqlitePool, task_id: &str) -> Result<Option<TaskRow>> {
    let row = sqlx::query(
        "SELECT task_id, name, command, network, origin_run_id, analysis_spec, created_at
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
            analysis_spec: r.try_get("analysis_spec")?,
            created_at: r.try_get("created_at")?,
        }),
        None => None,
    })
}

/// Lists all task rows, ordered by created_at.
pub async fn list(pool: &SqlitePool) -> Result<Vec<TaskRow>> {
    let rows = sqlx::query(
        "SELECT task_id, name, command, network, origin_run_id, analysis_spec, created_at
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
            analysis_spec: r.try_get("analysis_spec")?,
            created_at: r.try_get("created_at")?,
        });
    }
    Ok(out)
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
            analysis_spec: None,
            created_at: "2026-11-30T00:00:00Z".to_string(),
        };
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "task-001").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.command, "python3 report.py");

        let all = list(&pool).await.expect("list");
        assert_eq!(all.len(), 1);

        let deleted = delete(&pool, "task-001").await.expect("delete");
        assert!(deleted);
        let all2 = list(&pool).await.expect("list after delete");
        assert!(all2.is_empty());
    }
}
