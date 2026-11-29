//! Extraction watermark persistence (ADR-029). Replaces
//! `.ledger/connections/<id>/watermarks.json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `extraction_watermark` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionWatermarkRow {
    pub connection_id: String,
    pub resource: String,
    pub watermark: Value,
    pub updated_at: String,
    pub last_extraction_id: Option<String>,
}

/// Inserts or updates a watermark row (upsert on PK connection_id+resource).
pub async fn upsert(
    pool: &SqlitePool,
    connection_id: &str,
    resource: &str,
    watermark: &Value,
    last_extraction_id: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO extraction_watermark (connection_id, resource, watermark, updated_at, last_extraction_id)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(connection_id, resource) DO UPDATE SET
            watermark = excluded.watermark,
            updated_at = excluded.updated_at,
            last_extraction_id = excluded.last_extraction_id",
    )
    .bind(connection_id)
    .bind(resource)
    .bind(watermark)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(last_extraction_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches one watermark row.
pub async fn get(
    pool: &SqlitePool,
    connection_id: &str,
    resource: &str,
) -> Result<Option<ExtractionWatermarkRow>> {
    let row = sqlx::query(
        "SELECT connection_id, resource, watermark, updated_at, last_extraction_id
         FROM extraction_watermark WHERE connection_id = ? AND resource = ?",
    )
    .bind(connection_id)
    .bind(resource)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_from).transpose()?)
}

/// Lists all watermarks for one connection.
pub async fn list_for_connection(
    pool: &SqlitePool,
    connection_id: &str,
) -> Result<Vec<ExtractionWatermarkRow>> {
    let rows = sqlx::query(
        "SELECT connection_id, resource, watermark, updated_at, last_extraction_id
         FROM extraction_watermark WHERE connection_id = ?
         ORDER BY resource",
    )
    .bind(connection_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows.iter() {
        out.push(row_from(r)?);
    }
    Ok(out)
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<ExtractionWatermarkRow> {
    let watermark_text: String = r.try_get("watermark")?;
    let watermark: Value = serde_json::from_str(&watermark_text)
        .map_err(|e| crate::error::DbError::Serde(e.to_string()))?;
    Ok(ExtractionWatermarkRow {
        connection_id: r.try_get("connection_id")?,
        resource: r.try_get("resource")?,
        watermark,
        updated_at: r.try_get("updated_at")?,
        last_extraction_id: r.try_get("last_extraction_id")?,
    })
}
