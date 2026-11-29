//! Query run persistence (ADR-029). Replaces `.ledger/queries/<id>/manifest.json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `query_run` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryRunRow {
    pub query_id: String,
    pub sql: String,
    pub inputs: Value,
    pub max_rows: i64,
    pub status: String,
    pub schema: Option<Value>,
    pub row_count: Option<i64>,
    pub bytes: Option<i64>,
    pub result_ref: Option<String>,
    pub result_hash: Option<String>,
    pub error_code: Option<String>,
    pub initiated_by: Value,
    pub started_at: String,
    pub finished_at: String,
}

const SELECT_COLS: &str = "query_id, sql, inputs, max_rows, status, schema, row_count,
    bytes, result_ref, result_hash, error_code, initiated_by, started_at, finished_at";

/// Inserts a query_run row. The caller is responsible for having already
/// registered any parquet blobs via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &QueryRunRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO query_run (
            query_id, sql, inputs, max_rows, status, schema, row_count,
            bytes, result_ref, result_hash, error_code, initiated_by, started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.query_id)
    .bind(&row.sql)
    .bind(&row.inputs)
    .bind(row.max_rows)
    .bind(&row.status)
    .bind(&row.schema)
    .bind(row.row_count)
    .bind(row.bytes)
    .bind(&row.result_ref)
    .bind(&row.result_hash)
    .bind(&row.error_code)
    .bind(&row.initiated_by)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<QueryRunRow> {
    Ok(QueryRunRow {
        query_id: r.try_get("query_id")?,
        sql: r.try_get("sql")?,
        inputs: r.try_get("inputs")?,
        max_rows: r.try_get("max_rows")?,
        status: r.try_get("status")?,
        schema: r.try_get("schema")?,
        row_count: r.try_get("row_count")?,
        bytes: r.try_get("bytes")?,
        result_ref: r.try_get("result_ref")?,
        result_hash: r.try_get("result_hash")?,
        error_code: r.try_get("error_code")?,
        initiated_by: r.try_get("initiated_by")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

/// Fetches a query_run row by id.
pub async fn get(pool: &SqlitePool, query_id: &str) -> Result<Option<QueryRunRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM query_run WHERE query_id = ?"
    ))
    .bind(query_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_from).transpose()?)
}

/// Lists query_run rows, newest first.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<QueryRunRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM query_run ORDER BY started_at DESC LIMIT ?"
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

/// Removes a query_run row (retention).
pub async fn delete(pool: &SqlitePool, query_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM query_run WHERE query_id = ?")
        .bind(query_id)
        .execute(pool)
        .await?;
    Ok(())
}
