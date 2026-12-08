//! Transform run persistence (ADR-029).
//!
//! One row per transform execution: ad-hoc SQL and declared DAG nodes share
//! the table so every transform product resolves the same way.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `transform_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransformRunRow {
    pub transform_id: String,
    pub kind: String,
    pub node_id: Option<String>,
    pub parent_run_id: Option<String>,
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
    pub result_ref: Option<String>,
    pub result_hash: Option<String>,
    pub semantic_hash: Option<String>,
    pub evidence_ref: Option<String>,
    pub review_counts: Option<Value>,
    pub max_rows: Option<i64>,
    pub started_at: String,
    pub finished_at: String,
}

const SELECT_COLS: &str = "transform_id, kind, node_id, parent_run_id, name, implementation,
    script_hash, inputs, requires_review, reviewable_columns, status, error_code, initiated_by, retry_of, schema,
    row_count, bytes, result_ref, result_hash, semantic_hash, evidence_ref, review_counts,
    max_rows, started_at, finished_at";

/// Inserts a transform_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore`.
pub async fn insert(pool: &SqlitePool, row: &TransformRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO transform_run (
            transform_id, kind, node_id, parent_run_id, name, implementation, script_hash,
            inputs, requires_review, reviewable_columns, status, error_code, initiated_by, retry_of, schema,
            row_count, bytes, result_ref, result_hash, semantic_hash, evidence_ref,
            review_counts, max_rows, started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.transform_id)
    .bind(&row.kind)
    .bind(&row.node_id)
    .bind(&row.parent_run_id)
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
    .bind(&row.result_ref)
    .bind(&row.result_hash)
    .bind(&row.semantic_hash)
    .bind(&row.evidence_ref)
    .bind(&row.review_counts)
    .bind(row.max_rows)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<TransformRunRow> {
    Ok(TransformRunRow {
        transform_id: r.try_get("transform_id")?,
        kind: r.try_get("kind")?,
        node_id: r.try_get("node_id")?,
        parent_run_id: r.try_get("parent_run_id")?,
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
        result_ref: r.try_get("result_ref")?,
        result_hash: r.try_get("result_hash")?,
        semantic_hash: r.try_get("semantic_hash")?,
        evidence_ref: r.try_get("evidence_ref")?,
        review_counts: r.try_get("review_counts")?,
        max_rows: r.try_get("max_rows")?,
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

/// Lists transform_run rows of one kind, newest first.
pub async fn list_by_kind(
    pool: &SqlitePool,
    kind: &str,
    limit: usize,
) -> Result<Vec<TransformRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM transform_run WHERE kind = ? ORDER BY started_at DESC LIMIT ?"
    ))
    .bind(kind)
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

/// Refreshes the review bookkeeping after a row-level review action.
pub async fn update_review(
    pool: &SqlitePool,
    transform_id: &str,
    review_counts: Option<&Value>,
    row_count: Option<u64>,
    result_hash: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE transform_run
         SET review_counts = ?, row_count = ?, result_hash = ?
         WHERE transform_id = ?",
    )
    .bind(review_counts)
    .bind(row_count.map(|n| n as i64))
    .bind(result_hash)
    .bind(transform_id)
    .execute(pool)
    .await?;
    Ok(())
}
