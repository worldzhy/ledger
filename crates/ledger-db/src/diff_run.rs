//! Diff run persistence (ADR-029). Replaces `.ledger/diffs/<id>/manifest.json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `diff_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffRunRow {
    pub diff_id: String,
    pub left: Value,
    pub right: Value,
    pub key_columns: Option<Value>,
    pub schema_delta: Option<Value>,
    pub counts: Option<Value>,
    pub result_ref: Option<String>,
    pub result_hash: Option<String>,
    pub output_hash: Option<String>,
    pub status: String,
    pub error_code: Option<String>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    pub started_at: String,
    pub finished_at: String,
}

const SELECT_COLS: &str = "diff_id, left, right, key_columns, schema_delta, counts,
    result_ref, result_hash, output_hash, status, error_code, initiated_by, retry_of,
    started_at, finished_at";

/// Inserts a diff_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &DiffRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO diff_run (
            diff_id, left, right, key_columns, schema_delta, counts,
            result_ref, result_hash, output_hash, status, error_code, initiated_by,
            retry_of, started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.diff_id)
    .bind(&row.left)
    .bind(&row.right)
    .bind(&row.key_columns)
    .bind(&row.schema_delta)
    .bind(&row.counts)
    .bind(&row.result_ref)
    .bind(&row.result_hash)
    .bind(&row.output_hash)
    .bind(&row.status)
    .bind(&row.error_code)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<DiffRunRow> {
    Ok(DiffRunRow {
        diff_id: r.try_get("diff_id")?,
        left: r.try_get("left")?,
        right: r.try_get("right")?,
        key_columns: r.try_get("key_columns")?,
        schema_delta: r.try_get("schema_delta")?,
        counts: r.try_get("counts")?,
        result_ref: r.try_get("result_ref")?,
        result_hash: r.try_get("result_hash")?,
        output_hash: r.try_get("output_hash")?,
        status: r.try_get("status")?,
        error_code: r.try_get("error_code")?,
        initiated_by: r.try_get("initiated_by")?,
        retry_of: r.try_get("retry_of")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

/// Fetches a diff_run row by id.
pub async fn get(pool: &SqlitePool, diff_id: &str) -> Result<Option<DiffRunRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM diff_run WHERE diff_id = ?"
    ))
    .bind(diff_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_from).transpose()?)
}

/// Lists diff_run rows, newest first.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<DiffRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM diff_run ORDER BY started_at DESC LIMIT ?"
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

/// Removes a diff_run row (retention).
pub async fn delete(pool: &SqlitePool, diff_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM diff_run WHERE diff_id = ?")
        .bind(diff_id)
        .execute(pool)
        .await?;
    Ok(())
}
