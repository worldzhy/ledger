//! Schema migrations for the per-project SQLite (ADR-029).
//!
//! Table names are singular, aligned with the Rust struct naming
//! (`ExtractionRecord` -> `extraction`).

use sqlx::SqlitePool;

use crate::error::Result;

/// All migrations in order. Append-only: never edit an applied migration.
pub static MIGRATIONS: &[&str] = &[
    // 0001: initial schema (9 tables)
    include_str!("migrations/0001_initial.sql"),
    // 0002: extraction.files column (JSON shard manifest)
    include_str!("migrations/0002_extraction_files.sql"),
    // 0003: analysis_run.result_ref / evidence_ref (relative parquet paths)
    include_str!("migrations/0003_analysis_run_refs.sql"),
    // 0004: diff_run + query_run records (replace diff/query manifest.json)
    include_str!("migrations/0004_diff_query_runs.sql"),
    // 0005: task table realigned to RepeatableTask fields
    include_str!("migrations/0005_task_repeatable.sql"),
    // 0006: backup table (ADR-032), references unified parquet blob store
    include_str!("migrations/0006_backup.sql"),
    // 0007: analysis_run + deliver_run merged into task_run; task.status column
    include_str!("migrations/0007_task_run_merge.sql"),
    // 0008: backup.connection_id soft reference (restore prefill)
    include_str!("migrations/0008_backup_connection.sql"),
];

/// Runs every migration that has not been applied yet.
pub async fn run(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _migrations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        )",
    )
    .execute(pool)
    .await?;

    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let name = format!("{:04}", index);
        let applied: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM _migrations WHERE name = ?")
                .bind(&name)
                .fetch_optional(pool)
                .await?;
        if applied.is_some() {
            continue;
        }
        sqlx::query(sql).execute(pool).await?;
        sqlx::query("INSERT INTO _migrations (name) VALUES (?)")
            .bind(&name)
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrations_run_cleanly_on_a_fresh_db() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        // Running twice must be idempotent.
        run(&pool).await.expect("second run");
    }
}
