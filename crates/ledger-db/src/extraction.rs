//! Extraction record persistence (ADR-029, dual-hash per ADR-032).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `extraction` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionRow {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: String,
    pub status: String,
    pub primary_key: Option<Value>,
    pub schema: Value,
    pub row_count: i64,
    pub bytes: i64,
    /// File hash: parquet blob address + integrity check; FK -> parquet(sha256).
    /// None for failed rows.
    pub file_hash: Option<String>,
    /// Logical rows hash (schema + primary_key + rows): dedup only, no FK.
    /// None for failed rows.
    pub rows_hash: Option<String>,
    /// JSON array of BatchFile shards; None for rows mirrored before 0002.
    pub files: Option<Value>,
    pub watermark_before: Option<Value>,
    pub watermark_after: Option<Value>,
    pub initiated_by: Value,
    pub retry_of: Option<Value>,
    /// The task_run this extraction belongs to.
    pub task_run_id: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// Inserts an extraction row. The caller is responsible for having already
/// registered the parquet blob via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &ExtractionRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO extraction (
            extraction_id, connection_id, resource, write_mode, status,
            primary_key, schema, row_count, bytes, file_hash, rows_hash, files,
            watermark_before, watermark_after, initiated_by, retry_of, task_run_id,
            started_at, finished_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.extraction_id)
    .bind(&row.connection_id)
    .bind(&row.resource)
    .bind(&row.write_mode)
    .bind(&row.status)
    .bind(&row.primary_key)
    .bind(&row.schema)
    .bind(row.row_count)
    .bind(row.bytes)
    .bind(&row.file_hash)
    .bind(&row.rows_hash)
    .bind(&row.files)
    .bind(&row.watermark_before)
    .bind(&row.watermark_after)
    .bind(&row.initiated_by)
    .bind(&row.retry_of)
    .bind(&row.task_run_id)
    .bind(&row.started_at)
    .bind(&row.finished_at)
    .execute(pool)
    .await?;
    Ok(())
}

const SELECT_COLS: &str = "extraction_id, connection_id, resource, write_mode, status,
    primary_key, schema, row_count, bytes, file_hash, rows_hash, files,
    watermark_before, watermark_after, initiated_by, retry_of, task_run_id,
    started_at, finished_at";

fn map_row(r: &sqlx::sqlite::SqliteRow) -> Result<ExtractionRow> {
    Ok(ExtractionRow {
        extraction_id: r.try_get("extraction_id")?,
        connection_id: r.try_get("connection_id")?,
        resource: r.try_get("resource")?,
        write_mode: r.try_get("write_mode")?,
        status: r.try_get("status")?,
        primary_key: r.try_get("primary_key")?,
        schema: r.try_get("schema")?,
        row_count: r.try_get("row_count")?,
        bytes: r.try_get("bytes")?,
        file_hash: r.try_get("file_hash")?,
        rows_hash: r.try_get("rows_hash")?,
        files: r.try_get("files")?,
        watermark_before: r.try_get("watermark_before")?,
        watermark_after: r.try_get("watermark_after")?,
        initiated_by: r.try_get("initiated_by")?,
        retry_of: r.try_get("retry_of")?,
        task_run_id: r.try_get("task_run_id")?,
        started_at: r.try_get("started_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

/// Fetches an extraction row by id.
pub async fn get(pool: &SqlitePool, extraction_id: &str) -> Result<Option<ExtractionRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM extraction WHERE extraction_id = ?"
    ))
    .bind(extraction_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(map_row).transpose()?)
}

/// Lists extraction rows, newest first. Filters optional.
///
/// This is the DB-side replacement for directory scanning in
/// `ledger-parquet-catalog::list_extractions`. The caller still maps
/// `ExtractionRow` back to `ExtractionRecord` via `serde_json`.
pub async fn list(
    pool: &SqlitePool,
    connection_id: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ExtractionRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM extraction
         WHERE (? IS NULL OR connection_id = ?)
           AND (? IS NULL OR resource = ?)
         ORDER BY started_at DESC
         LIMIT ?"
    ))
    .bind(connection_id)
    .bind(connection_id)
    .bind(resource)
    .bind(resource)
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    rows.iter().map(map_row).collect()
}

/// Deletes one extraction row. Caller must have already removed the
/// content-addressed parquet blob referenced by `file_hash`.
pub async fn delete(pool: &SqlitePool, extraction_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM extraction WHERE extraction_id = ?")
        .bind(extraction_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Counts how many extraction rows reference a given `file_hash`. Used by
/// the catalog to decide whether a content-addressed blob can be safely
/// deleted (R10-03/04: dedup-aware reference check).
pub async fn count_by_file_hash(pool: &SqlitePool, file_hash: &str) -> Result<u64> {
    let row: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM extraction WHERE file_hash = ?")
        .bind(file_hash)
        .fetch_one(pool)
        .await?;
    Ok(row.0 as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn insert_and_get_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = ExtractionRow {
            extraction_id: "ext-1".to_string(),
            connection_id: "conn-1".to_string(),
            resource: "orders".to_string(),
            write_mode: "replace".to_string(),
            status: "committed".to_string(),
            primary_key: Some(serde_json::json!(["id"])),
            schema: serde_json::json!([]),
            row_count: 100,
            bytes: 2048,
            file_hash: Some("a".repeat(64)),
            rows_hash: Some("b".repeat(64)),
            files: Some(
                serde_json::json!([{"path": "shard-0.parquet", "sha256": "a".repeat(64), "rowCount": 100}]),
            ),
            watermark_before: None,
            watermark_after: Some(serde_json::json!({"created_at": "2026-01-01"})),
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            task_run_id: None,
            started_at: "2026-11-29T00:00:00Z".to_string(),
            finished_at: "2026-11-29T00:01:00Z".to_string(),
        };
        // Insert a dummy connection row first (FK constraint).
        sqlx::query("INSERT INTO connection (connection_id, label, kind, config, created_at, updated_at) VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))")
            .bind(&row.connection_id)
            .bind("Test Connection")
            .bind("postgres")
            .bind("{}")
            .execute(&pool)
            .await
            .expect("insert connection row");
        // Insert a dummy parquet blob first (FK constraint on file_hash).
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, ?, datetime('now'))",
        )
        .bind(&row.file_hash)
        .bind(row.bytes)
        .execute(&pool)
        .await
        .expect("insert parquet row");
        insert(&pool, &row).await.expect("insert");
        let fetched = get(&pool, "ext-1").await.expect("get");
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.extraction_id, "ext-1");
        assert_eq!(fetched.row_count, 100);
        assert_eq!(fetched.file_hash, Some("a".repeat(64)));
        assert_eq!(fetched.rows_hash, Some("b".repeat(64)));
    }

    #[tokio::test]
    async fn list_filters_and_orders_newest_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        // One connection row.
        sqlx::query("INSERT INTO connection (connection_id, label, kind, config, created_at, updated_at) VALUES ('conn-a', 'a', 'pg', '{}', datetime('now'), datetime('now'))")
            .execute(&pool)
            .await
            .expect("conn");
        // Two extractions on resource 'orders', one on 'customers'.
        for (id, resource, started) in [
            ("ext-old", "orders", "2026-01-01T00:00:00Z"),
            ("ext-new", "orders", "2026-06-01T00:00:00Z"),
            ("ext-cust", "customers", "2026-03-01T00:00:00Z"),
        ] {
            let hash = format!("{id}-hash");
            sqlx::query("INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, 1024, datetime('now'))")
                .bind(&hash)
                .execute(&pool).await.expect("parquet");
            let row = ExtractionRow {
                extraction_id: id.to_string(),
                connection_id: "conn-a".to_string(),
                resource: resource.to_string(),
                write_mode: "replace".to_string(),
                status: "committed".to_string(),
                primary_key: None,
                schema: serde_json::json!([]),
                row_count: 10,
                bytes: 1024,
                file_hash: Some(hash),
                rows_hash: Some("b".repeat(64)),
                files: None,
                watermark_before: None,
                watermark_after: None,
                initiated_by: serde_json::json!({}),
                retry_of: None,
                task_run_id: None,
                started_at: started.to_string(),
                finished_at: started.to_string(),
            };
            insert(&pool, &row).await.expect("insert");
        }
        // Filter to orders: should return ext-new then ext-old.
        let orders = list(&pool, Some("conn-a"), Some("orders"), 10)
            .await
            .expect("list");
        let ids: Vec<&str> = orders.iter().map(|r| r.extraction_id.as_str()).collect();
        assert_eq!(ids, vec!["ext-new", "ext-old"]);
        // Filter to customers.
        let customers = list(&pool, Some("conn-a"), Some("customers"), 10)
            .await
            .expect("list");
        assert_eq!(customers.len(), 1);
        assert_eq!(customers[0].extraction_id, "ext-cust");
    }
}
