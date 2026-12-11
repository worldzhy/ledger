//!
//! One row per declared DAG transform execution. Every product resolves through
//! the same Parquet catalog and retains its exact task/run/node provenance.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `transform_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransformRunRow {
    pub transform_id: String,
    pub task_id: String,
    pub parent_run_id: String,
    pub node_id: String,
    pub name: String,
    pub implementation: String,
    pub script_hash: String,
    pub inputs: Value,
    pub requires_review: bool,
    pub reviewable_columns: Value,
    pub status: String,
    pub error_code: Option<String>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    pub schema: Option<Value>,
    pub row_count: Option<i64>,
    pub bytes: Option<i64>,
    pub result_hash: Option<String>,
    pub semantic_hash: Option<String>,
    pub evidence_hash: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

const SELECT_COLS: &str = "transform_id, task_id, parent_run_id, node_id, name, implementation,
    script_hash, inputs, requires_review, reviewable_columns, status, error_code, initiated_by, retry_of, schema,
    row_count, bytes, result_hash, semantic_hash, evidence_hash, started_at, finished_at";

/// Inserts a transform_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore`.
pub async fn insert(pool: &SqlitePool, row: &TransformRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO transform_run (
            transform_id, task_id, parent_run_id, node_id, name, implementation, script_hash,
            inputs, requires_review, reviewable_columns, status, error_code, initiated_by, retry_of, schema,
            row_count, bytes, result_hash, semantic_hash, evidence_hash, started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.transform_id)
    .bind(&row.task_id)
    .bind(&row.parent_run_id)
    .bind(&row.node_id)
    .bind(&row.name)
    .bind(&row.implementation)
    .bind(&row.script_hash)
    .bind(&row.inputs)
    .bind(row.requires_review)
    .bind(&row.reviewable_columns)
    .bind(&row.status)
    .bind(&row.error_code)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.schema)
    .bind(row.row_count)
    .bind(row.bytes)
    .bind(&row.result_hash)
    .bind(&row.semantic_hash)
    .bind(&row.evidence_hash)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<TransformRunRow> {
    Ok(TransformRunRow {
        transform_id: r.try_get("transform_id")?,
        task_id: r.try_get("task_id")?,
        parent_run_id: r.try_get("parent_run_id")?,
        node_id: r.try_get("node_id")?,
        name: r.try_get("name")?,
        implementation: r.try_get("implementation")?,
        script_hash: r.try_get("script_hash")?,
        inputs: r.try_get("inputs")?,
        requires_review: r.try_get("requires_review")?,
        reviewable_columns: r.try_get("reviewable_columns")?,
        status: r.try_get("status")?,
        error_code: r.try_get("error_code")?,
        initiated_by: r.try_get("initiated_by")?,
        retry_of: r.try_get("retry_of")?,
        schema: r.try_get("schema")?,
        row_count: r.try_get("row_count")?,
        bytes: r.try_get("bytes")?,
        result_hash: r.try_get("result_hash")?,
        semantic_hash: r.try_get("semantic_hash")?,
        evidence_hash: r.try_get("evidence_hash")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

/// Fetches a transform_run row by id.
pub async fn get(pool: &SqlitePool, transform_id: &str) -> Result<Option<TransformRunRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM transform_run WHERE transform_id = ?"
    ))
    .bind(transform_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_from).transpose()
}

/// Lists transform_run rows, newest first.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<TransformRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM transform_run ORDER BY started_at DESC LIMIT ?"
    ))
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

/// Removes a transform_run row (retention).
pub async fn delete(pool: &SqlitePool, transform_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM transform_run WHERE transform_id = ?")
        .bind(transform_id)
        .execute(pool)
        .await?;
    Ok(())
}
