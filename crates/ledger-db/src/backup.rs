//! Backup persistence (ADR-032). A backup row references the unified parquet
//! blob store and records which task_run captured it, which target table it
//! covers, and when. It is the source of truth the restore flow reads from to
//! pick a backup blob as a deliver input (DataSetRef::Backup).

use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::error::Result;

/// One row of the `backup` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRow {
    pub backup_id: String,
    pub parquet_hash: String,
    /// The task_run this backup was captured by; `None` until the run
    /// finalizes — a dry-run backup may never be approved (ADR-032 decision).
    pub task_run_id: Option<String>,
    /// The connection the before-image was captured against. Soft reference
    /// (no FK): lets restore prefill "same connection" without forcing the
    /// user to re-pick it. `None` for rows captured before migration 0008.
    pub connection_id: Option<String>,
    pub target_table: String,
    pub created_at: String,
}

const SELECT_COLS: &str =
    "backup_id, parquet_hash, task_run_id, connection_id, target_table, created_at";

/// Inserts a backup row. The caller is responsible for having already
/// registered the parquet blob via `ParquetStore::put`.
pub async fn insert(pool: &SqlitePool, row: &BackupRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO backup (backup_id, parquet_hash, task_run_id, connection_id, target_table, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.backup_id)
    .bind(&row.parquet_hash)
    .bind(&row.task_run_id)
    .bind(&row.connection_id)
    .bind(&row.target_table)
    .bind(&row.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Backfills `task_run_id` after the run finalizes (the dry-run backup
/// was written before the task_run row existed).
pub async fn attach_run(
    pool: &SqlitePool,
    backup_id: &str,
    task_run_id: &str,
) -> Result<()> {
    sqlx::query("UPDATE backup SET task_run_id = ? WHERE backup_id = ?")
        .bind(task_run_id)
        .bind(backup_id)
        .execute(pool)
        .await?;
    Ok(())
}

fn row_from(r: &sqlx::sqlite::SqliteRow) -> Result<BackupRow> {
    Ok(BackupRow {
        backup_id: r.try_get("backup_id")?,
        parquet_hash: r.try_get("parquet_hash")?,
        task_run_id: r.try_get("task_run_id")?,
        connection_id: r.try_get("connection_id")?,
        target_table: r.try_get("target_table")?,
        created_at: r.try_get("created_at")?,
    })
}

/// Fetches a backup row by id.
pub async fn get(pool: &SqlitePool, backup_id: &str) -> Result<Option<BackupRow>> {
    let row = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM backup WHERE backup_id = ?"
    ))
    .bind(backup_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(row_from).transpose()?)
}

/// Lists backup rows, newest first.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<BackupRow>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM backup ORDER BY created_at DESC LIMIT ?"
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

/// Removes a backup row (retention / manual delete). The referenced parquet
/// blob is reclaimed separately by the orphan sweep.
pub async fn delete(pool: &SqlitePool, backup_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM backup WHERE backup_id = ?")
        .bind(backup_id)
        .execute(pool)
        .await?;
    Ok(())
}
