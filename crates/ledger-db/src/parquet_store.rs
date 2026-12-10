//! Content-addressed parquet blob store (ADR-029 / ADR-032).
//!
//! Files live at `<project_root>/.ledger/parquet/<full_sha256>.parquet` —
//! the same layout [`ledger_parquet_catalog::paths::parquet_file`] uses, so
//! the store and the catalog agree on blob locations (R10-02 / round10 P0).
//! The `parquet` table in `ledger.db` is the index.

use std::path::{Path, PathBuf};

use ledger_types::sha256_hex;
use sqlx::SqlitePool;
use tokio::fs;

use crate::error::{DbError, Result};

/// Content-addressed parquet blob store.
pub struct ParquetStore {
    dir: PathBuf,
    pool: SqlitePool,
}

impl ParquetStore {
    /// Opens the store at `<project_root>/.ledger/parquet/`.
    pub async fn new(project_root: &Path, pool: SqlitePool) -> Result<Self> {
        let dir = project_root.join(".ledger").join("parquet");
        fs::create_dir_all(&dir).await.map_err(|error| {
            DbError::Io(format!("cannot create parquet dir `{dir:?}`: {error}"))
        })?;
        Ok(Self { dir, pool })
    }

    /// Writes a parquet blob. If the content hash already exists, the file
    /// is not duplicated (natural dedup). Returns the full sha256 hex.
    pub async fn put(&self, bytes: &[u8], row_count: Option<i64>) -> Result<String> {
        let hash = sha256_hex(bytes);
        let path = self.file_path(&hash);
        if !path.exists() {
            // Write to temp then rename atomically (same pattern as
            // postgres/sqlite snapshot_pg_rows).
            let tmp_dir = self.dir.join("tmp");
            fs::create_dir_all(&tmp_dir).await.map_err(|error| {
                DbError::Io(format!(
                    "cannot create parquet tmp dir `{tmp_dir:?}`: {error}"
                ))
            })?;
            let tmp = tmp_dir.join(format!("{hash}.parquet.tmp"));
            fs::write(&tmp, bytes).await.map_err(|error| {
                DbError::Io(format!("cannot write temp parquet `{tmp:?}`: {error}"))
            })?;
            fs::rename(&tmp, &path).await.map_err(|error| {
                DbError::Io(format!("cannot rename temp parquet `{tmp:?}`: {error}"))
            })?;
        }
        // Upsert the index row.
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, row_count, created_at)
             VALUES (?, ?, ?, datetime('now'))
             ON CONFLICT(sha256) DO UPDATE SET row_count = COALESCE(excluded.row_count, parquet.row_count)",
        )
        .bind(&hash)
        .bind(bytes.len() as i64)
        .bind(row_count)
        .execute(&self.pool)
        .await?;
        Ok(hash)
    }

    /// Reads a parquet blob by its full sha256 hex.
    pub async fn get(&self, hash: &str) -> Result<Vec<u8>> {
        let path = self.file_path(hash);
        if !path.exists() {
            return Err(DbError::NotFound(format!(
                "parquet blob `{hash}` not found at `{path:?}`"
            )));
        }
        fs::read(&path)
            .await
            .map_err(|error| DbError::Io(format!("cannot read `{path:?}`: {error}")))
    }

    /// Verifies and indexes a blob already committed at its content-addressed
    /// path. The file's actual size and hash are authoritative.
    pub async fn index(&self, sha256: &str, row_count: Option<i64>) -> Result<i64> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(DbError::Other(format!("invalid SHA-256 `{sha256}`")));
        }
        let path = self.file_path(sha256);
        let bytes = fs::read(&path).await.map_err(|error| {
            DbError::Io(format!("cannot read committed parquet `{path:?}`: {error}"))
        })?;
        let actual = sha256_hex(&bytes);
        if actual != sha256 {
            return Err(DbError::Other(format!(
                "committed parquet hash mismatch: expected `{sha256}`, found `{actual}`"
            )));
        }
        let size_bytes = bytes.len() as i64;
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, row_count, created_at)
             VALUES (?, ?, ?, datetime('now'))
             ON CONFLICT(sha256) DO UPDATE SET
                size_bytes = excluded.size_bytes,
                row_count = COALESCE(excluded.row_count, parquet.row_count)",
        )
        .bind(sha256)
        .bind(size_bytes)
        .bind(row_count)
        .execute(&self.pool)
        .await?;
        Ok(size_bytes)
    }

    fn file_path(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.parquet"))
    }
}

/// Counts every metadata reference to a content-addressed blob. Callers must
/// remove their own row first, then reclaim the file only when this returns 0.
pub async fn count_references(pool: &SqlitePool, sha256: &str) -> Result<u64> {
    let row: (i64,) = sqlx::query_as(
        "SELECT
             (SELECT COUNT(*) FROM extraction WHERE file_hash = ?) +
             (SELECT COUNT(*) FROM diff_run WHERE result_hash = ?) +
             (SELECT COUNT(*) FROM transform_run WHERE result_hash = ? OR evidence_hash = ?) +
             (SELECT COUNT(*) FROM backup WHERE file_hash = ?)",
    )
    .bind(sha256)
    .bind(sha256)
    .bind(sha256)
    .bind(sha256)
    .bind(sha256)
    .fetch_one(pool)
    .await?;
    Ok(row.0 as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn put_then_get_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let store = ParquetStore::new(dir.path(), pool).await.expect("store");
        let bytes = b"fake parquet bytes";
        let hash = store.put(bytes, Some(10)).await.expect("put");
        let read = store.get(&hash).await.expect("get");
        assert_eq!(read, bytes);
    }

    #[tokio::test]
    async fn dedup_same_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let store = ParquetStore::new(dir.path(), pool).await.expect("store");
        let bytes = b"same content";
        let h1 = store.put(bytes, Some(1)).await.expect("put 1");
        let h2 = store.put(bytes, Some(1)).await.expect("put 2");
        assert_eq!(h1, h2);
        // Only one file on disk.
        let files: Vec<_> = std::fs::read_dir(dir.path().join(".ledger").join("parquet"))
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .collect();
        assert_eq!(files.len(), 1);
    }
}
