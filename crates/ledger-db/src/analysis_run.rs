//! Analysis run persistence (ADR-029).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `analysis_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisRunRow {
    pub analysis_run_id: String,
    pub flow_name: String,
    pub script_hash: String,
    pub param_hash: String,
    pub requires_review: bool,
    pub inputs: Value,
    pub schema: Option<Value>,
    pub row_count: Option<i64>,
    pub result_hash: Option<String>,
    pub semantic_hash: Option<String>,
    pub evidence_hash: Option<String>,
    /// Relative path of result parquet inside the analysis dir (e.g. "result.parquet").
    pub result_ref: Option<String>,
    /// Relative path of evidence parquet (e.g. "evidence.parquet").
    pub evidence_ref: Option<String>,
    pub review_counts: Option<Value>,
    pub status: String,
    pub error_code: Option<String>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    pub run_id: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// Inserts an analysis_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &AnalysisRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO analysis_run (
            analysis_run_id, flow_name, script_hash, param_hash, requires_review,
            inputs, schema, row_count, result_hash, semantic_hash, evidence_hash,
            result_ref, evidence_ref, review_counts, status, error_code, initiated_by,
            retry_of, run_id, started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.analysis_run_id)
    .bind(&row.flow_name)
    .bind(&row.script_hash)
    .bind(&row.param_hash)
    .bind(row.requires_review)
    .bind(&row.inputs)
    .bind(&row.schema)
    .bind(row.row_count)
    .bind(&row.result_hash)
    .bind(&row.semantic_hash)
    .bind(&row.evidence_hash)
    .bind(&row.result_ref)
    .bind(&row.evidence_ref)
    .bind(&row.review_counts)
    .bind(&row.status)
    .bind(&row.error_code)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.run_id)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches an analysis_run row by id.
pub async fn get(pool: &SqlitePool, analysis_run_id: &str) -> Result<Option<AnalysisRunRow>> {
    let row = sqlx::query(
        "SELECT analysis_run_id, flow_name, script_hash, param_hash, requires_review,
                inputs, schema, row_count, result_hash, semantic_hash, evidence_hash,
                result_ref, evidence_ref, review_counts, status, error_code, initiated_by,
                retry_of, run_id, started_at, finished_at
         FROM analysis_run WHERE analysis_run_id = ?",
    )
    .bind(analysis_run_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some(r) => Some(AnalysisRunRow {
            analysis_run_id: r.try_get("analysis_run_id")?,
            flow_name: r.try_get("flow_name")?,
            script_hash: r.try_get("script_hash")?,
            param_hash: r.try_get("param_hash")?,
            requires_review: r.try_get("requires_review")?,
            inputs: r.try_get("inputs")?,
            schema: r.try_get("schema")?,
            row_count: r.try_get("row_count")?,
            result_hash: r.try_get("result_hash")?,
            semantic_hash: r.try_get("semantic_hash")?,
            evidence_hash: r.try_get("evidence_hash")?,
            result_ref: r.try_get("result_ref")?,
            evidence_ref: r.try_get("evidence_ref")?,
            review_counts: r.try_get("review_counts")?,
            status: r.try_get("status")?,
            error_code: r.try_get("error_code")?,
            initiated_by: r.try_get("initiated_by")?,
            retry_of: r.try_get("retry_of")?,
            run_id: r.try_get("run_id")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
        }),
        None => None,
    })
}

/// Lists analysis_run rows, newest first.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<AnalysisRunRow>> {
    let rows = sqlx::query(
        "SELECT analysis_run_id, flow_name, script_hash, param_hash, requires_review,
                inputs, schema, row_count, result_hash, semantic_hash, evidence_hash,
                result_ref, evidence_ref, review_counts, status, error_code, initiated_by,
                retry_of, run_id, started_at, finished_at
         FROM analysis_run
         ORDER BY started_at DESC
         LIMIT ?",
    )
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(AnalysisRunRow {
            analysis_run_id: r.try_get("analysis_run_id")?,
            flow_name: r.try_get("flow_name")?,
            script_hash: r.try_get("script_hash")?,
            param_hash: r.try_get("param_hash")?,
            requires_review: r.try_get("requires_review")?,
            inputs: r.try_get("inputs")?,
            schema: r.try_get("schema")?,
            row_count: r.try_get("row_count")?,
            result_hash: r.try_get("result_hash")?,
            semantic_hash: r.try_get("semantic_hash")?,
            evidence_hash: r.try_get("evidence_hash")?,
            result_ref: r.try_get("result_ref")?,
            evidence_ref: r.try_get("evidence_ref")?,
            review_counts: r.try_get("review_counts")?,
            status: r.try_get("status")?,
            error_code: r.try_get("error_code")?,
            initiated_by: r.try_get("initiated_by")?,
            retry_of: r.try_get("retry_of")?,
            run_id: r.try_get("run_id")?,
            started_at: r.try_get("started_at")?,
            finished_at: r.try_get("finished_at")?,
        });
    }
    Ok(out)
}

/// Updates review-related fields on an existing analysis_run row. Used by
/// the review workflow after it mutates the result parquet and writes back
/// the manifest; keeps the DB in sync with the JSON read model.
pub async fn update_review(
    pool: &SqlitePool,
    analysis_run_id: &str,
    review_counts: Option<&Value>,
    row_count: Option<u64>,
    result_hash: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE analysis_run
         SET review_counts = ?, row_count = ?, result_hash = ?
         WHERE analysis_run_id = ?",
    )
    .bind(review_counts)
    .bind(row_count.map(|n| n as i64))
    .bind(result_hash)
    .bind(analysis_run_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes an analysis_run row (retention).
pub async fn delete(pool: &SqlitePool, analysis_run_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM analysis_run WHERE analysis_run_id = ?")
        .bind(analysis_run_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn insert_and_get_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = AnalysisRunRow {
            analysis_run_id: "ana-1".to_string(),
            flow_name: "sales-daily".to_string(),
            script_hash: "b".repeat(64),
            param_hash: "c".repeat(64),
            requires_review: false,
            inputs: serde_json::json!([]),
            schema: None,
            row_count: Some(50),
            result_hash: Some("a".repeat(64)),
            semantic_hash: None,
            evidence_hash: None,
            result_ref: Some("result.parquet".to_string()),
            evidence_ref: None,
            review_counts: None,
            status: "succeeded".to_string(),
            error_code: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            run_id: None,
            started_at: "2026-11-29T00:00:00Z".to_string(),
            finished_at: "2026-11-29T00:05:00Z".to_string(),
        };
        // Insert dummy parquet blob for result_hash FK.
        sqlx::query("INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, ?, datetime('now'))")
            .bind(&row.result_hash.as_ref().unwrap())
            .bind(1024i64)
            .execute(&pool)
            .await
            .expect("insert parquet row");
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "ana-1").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.analysis_run_id, "ana-1");
        assert_eq!(fetched.row_count, Some(50));
    }
}
