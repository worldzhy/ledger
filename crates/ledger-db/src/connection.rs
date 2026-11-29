//! Connection table CRUD (ADR-029).
//!
//! The connection table is the parent of extraction and watermark. Writes
//! must go through [`upsert`] so callers never hand-write SQL.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `connection` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionRow {
    pub connection_id: String,
    pub label: String,
    pub kind: String,
    pub config: Value,
}

/// Inserts or updates a connection row. Used by extraction / analysis
/// mirrors to satisfy the FK before writing child rows.
pub async fn upsert(
    pool: &SqlitePool,
    row: &ConnectionRow,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO connection (connection_id, label, kind, config, created_at, updated_at)
         VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))
         ON CONFLICT(connection_id) DO UPDATE SET
            label = excluded.label,
            kind = excluded.kind,
            config = excluded.config,
            updated_at = datetime('now')",
    )
    .bind(&row.connection_id)
    .bind(&row.label)
    .bind(&row.kind)
    .bind(&row.config)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches a connection row by id.
pub async fn get(pool: &SqlitePool, connection_id: &str) -> Result<Option<ConnectionRow>> {
    let row = sqlx::query(
        "SELECT connection_id, label, kind, config
         FROM connection WHERE connection_id = ?",
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some(r) => Some(ConnectionRow {
            connection_id: r.try_get("connection_id")?,
            label: r.try_get("label")?,
            kind: r.try_get("kind")?,
            config: r.try_get("config")?,
        }),
        None => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn upsert_is_idempotent_and_updates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = ConnectionRow {
            connection_id: "conn-1".to_string(),
            label: "prod pg".to_string(),
            kind: "postgres".to_string(),
            config: serde_json::json!({"host": "localhost"}),
        };
        upsert(&pool, &row).await.expect("upsert");
        let mut updated = row.clone();
        updated.label = "prod pg (renamed)".to_string();
        upsert(&pool, &updated).await.expect("upsert again");
        let fetched = get(&pool, "conn-1").await.expect("get").expect("row");
        assert_eq!(fetched.label, "prod pg (renamed)");
        assert_eq!(fetched.kind, "postgres");
    }
}
