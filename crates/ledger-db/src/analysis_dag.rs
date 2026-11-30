//! Analysis DAG persistence (ADR-029).
//!
//! A finalized DAG product: the result of an exploring-phase task_run that
//! the user accepted (`ready`). Once a DAG row exists for a task, the task
//! transitions from `exploring` to `deliverable`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `analysis_dag` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisDagRow {
    pub dag_id: String,
    pub blob_hash: String,
    pub note: Option<String>,
    /// The exploring-phase task_run that produced this DAG (ADR-029 2026-12-01 revision).
    pub source_task_run_id: Option<String>,
    pub dag_schema: Value,
    pub created_at: String,
    pub created_by: Value,
}

/// Inserts an analysis_dag row. The caller is responsible for having already
/// registered the parquet blob via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &AnalysisDagRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO analysis_dag (
            dag_id, blob_hash, note, source_task_run_id, dag_schema,
            created_at, created_by
        ) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.dag_id)
    .bind(&row.blob_hash)
    .bind(&row.note)
    .bind(&row.source_task_run_id)
    .bind(&row.dag_schema)
    .bind(&row.created_at)
    .bind(&row.created_by)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches an analysis_dag row by id.
pub async fn get(pool: &SqlitePool, dag_id: &str) -> Result<Option<AnalysisDagRow>> {
    let row = sqlx::query(
        "SELECT dag_id, blob_hash, note, source_task_run_id, dag_schema,
                created_at, created_by
         FROM analysis_dag WHERE dag_id = ?",
    )
    .bind(dag_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some(r) => Some(AnalysisDagRow {
            dag_id: r.try_get("dag_id")?,
            blob_hash: r.try_get("blob_hash")?,
            note: r.try_get("note")?,
            source_task_run_id: r.try_get("source_task_run_id")?,
            dag_schema: r.try_get("dag_schema")?,
            created_at: r.try_get("created_at")?,
            created_by: r.try_get("created_by")?,
        }),
        None => None,
    })
}

/// Fetches the analysis_dag row finalized for one task, newest first.
///
/// `task_id` is carried by `created_by` — the row has no dedicated task
/// column (the finalized DAG is authored by the agent conversation that
/// owns the task). `None` means the task has not been finalized yet
/// (status must still be `exploring`).
pub async fn list_by_task(
    pool: &SqlitePool,
    task_id: &str,
    limit: usize,
) -> Result<Vec<AnalysisDagRow>> {
    let rows = sqlx::query(
        "SELECT dag_id, blob_hash, note, source_task_run_id, dag_schema,
                created_at, created_by
         FROM analysis_dag
         WHERE json_extract(created_by, '$.taskId') = ?
         ORDER BY created_at DESC LIMIT ?",
    )
    .bind(task_id)
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(AnalysisDagRow {
            dag_id: r.try_get("dag_id")?,
            blob_hash: r.try_get("blob_hash")?,
            note: r.try_get("note")?,
            source_task_run_id: r.try_get("source_task_run_id")?,
            dag_schema: r.try_get("dag_schema")?,
            created_at: r.try_get("created_at")?,
            created_by: r.try_get("created_by")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn insert_and_get_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = AnalysisDagRow {
            dag_id: "ab12cd34ef56".to_string(),
            blob_hash: "a".repeat(64),
            note: Some("双十一前的基线".to_string()),
            source_task_run_id: None,
            dag_schema: serde_json::json!({"nodes": [], "edges": []}),
            created_at: "2026-12-01T00:00:00Z".to_string(),
            created_by: serde_json::json!({"kind": "user"}),
        };
        // Insert dummy parquet blob for blob_hash FK.
        sqlx::query("INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, ?, datetime('now'))")
            .bind(&row.blob_hash)
            .bind(1024i64)
            .execute(&pool)
            .await
            .expect("insert parquet row");
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "ab12cd34ef56").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.dag_id, "ab12cd34ef56");
        assert_eq!(fetched.note, Some("双十一前的基线".to_string()));
    }
}
