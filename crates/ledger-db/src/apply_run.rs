//! Apply run persistence (ADR-029).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `apply_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyRunRow {
    pub apply_run_id: String,
    pub plan: Value,
    pub approved_preview: Value,
    pub rerun_preview: Option<Value>,
    pub second_gate_passed: Option<bool>,
    pub written_rows: Option<i64>,
    pub reconciliation: Option<Value>,
    pub source_dag_id: Option<String>,
    pub status: String,
    pub created_at: String,
    pub executed_at: Option<String>,
}

/// Inserts an apply_run row.
pub async fn insert(pool: &SqlitePool, row: &ApplyRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO apply_run (
            apply_run_id, plan, approved_preview, rerun_preview,
            second_gate_passed, written_rows, reconciliation, source_dag_id,
            status, created_at, executed_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.apply_run_id)
    .bind(&row.plan)
    .bind(&row.approved_preview)
    .bind(&row.rerun_preview)
    .bind(row.second_gate_passed)
    .bind(row.written_rows)
    .bind(&row.reconciliation)
    .bind(&row.source_dag_id)
    .bind(&row.status)
    .bind(&row.created_at)
    .bind(&row.executed_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches an apply_run row by id.
pub async fn get(pool: &SqlitePool, apply_run_id: &str) -> Result<Option<ApplyRunRow>> {
    let row = sqlx::query(
        "SELECT apply_run_id, plan, approved_preview, rerun_preview,
                second_gate_passed, written_rows, reconciliation, source_dag_id,
                status, created_at, executed_at
         FROM apply_run WHERE apply_run_id = ?",
    )
    .bind(apply_run_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some(r) => Some(ApplyRunRow {
            apply_run_id: r.try_get("apply_run_id")?,
            plan: r.try_get("plan")?,
            approved_preview: r.try_get("approved_preview")?,
            rerun_preview: r.try_get("rerun_preview")?,
            second_gate_passed: r.try_get("second_gate_passed")?,
            written_rows: r.try_get("written_rows")?,
            reconciliation: r.try_get("reconciliation")?,
            source_dag_id: r.try_get("source_dag_id")?,
            status: r.try_get("status")?,
            created_at: r.try_get("created_at")?,
            executed_at: r.try_get("executed_at")?,
        }),
        None => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn insert_and_get_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = ApplyRunRow {
            apply_run_id: "ap-1".to_string(),
            plan: serde_json::json!({"strategy": "updateListed"}),
            approved_preview: serde_json::json!({"affected_rows": 100}),
            rerun_preview: None,
            second_gate_passed: Some(true),
            written_rows: Some(100),
            reconciliation: None,
            source_dag_id: None,
            status: "executed".to_string(),
            created_at: "2026-11-29T00:00:00Z".to_string(),
            executed_at: Some("2026-11-29T00:10:00Z".to_string()),
        };
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "ap-1").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.apply_run_id, "ap-1");
        assert_eq!(fetched.written_rows, Some(100));
    }
}
