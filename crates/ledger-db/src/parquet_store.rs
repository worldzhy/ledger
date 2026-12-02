//! Content-addressed parquet blob store (ADR-029 / ADR-032).
//!
//! Files live at `<project_root>/.ledger/parquet/<full_sha256>.parquet` —
//! the same layout [`ledger_parquet_catalog::paths::parquet_file`] uses, so
//! the store and the catalog agree on blob locations (R10-02 / round10 P0).
//! The `parquet` table in `ledger.db` is the index.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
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
            let tmp = path.with_extension("parquet.tmp");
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

    /// Ensures the `parquet` index row exists for an already-computed hash,
    /// without moving bytes into the content-addressed store.
    ///
    /// Used by the ADR-029 transition period: upstream callers still keep
    /// parquet files under `.ledger/...`, but child tables reference
    /// `parquet(sha256)` via FK, so we need a stub index row. When the
    /// read path is migrated to ledger.db, [`put`](Self::put) replaces this.
    pub async fn touch_index(
        &self,
        sha256: &str,
        size_bytes: i64,
        row_count: Option<i64>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, row_count, created_at)
             VALUES (?, ?, ?, datetime('now'))
             ON CONFLICT(sha256) DO UPDATE SET
                size_bytes = MAX(parquet.size_bytes, excluded.size_bytes),
                row_count = COALESCE(excluded.row_count, parquet.row_count)",
        )
        .bind(sha256)
        .bind(size_bytes)
        .bind(row_count)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes unreferenced blobs (ref_count = 0). Returns the count of
    /// deleted files.
    pub async fn gc(&self) -> Result<u64> {
        let orphans: Vec<(String,)> =
            sqlx::query_as("SELECT sha256 FROM parquet WHERE ref_count = 0")
                .fetch_all(&self.pool)
                .await?;
        let mut deleted = 0u64;
        for (hash,) in orphans {
            let path = self.file_path(&hash);
            if path.exists() {
                fs::remove_file(&path)
                    .await
                    .map_err(|error| DbError::Io(format!("cannot delete `{path:?}`: {error}")))?;
                deleted += 1;
            }
            sqlx::query("DELETE FROM parquet WHERE sha256 = ?")
                .bind(&hash)
                .execute(&self.pool)
                .await?;
        }
        Ok(deleted)
    }

    /// Increments the cached reference count for a blob.
    pub async fn inc_ref(&self, hash: &str) -> Result<()> {
        sqlx::query("UPDATE parquet SET ref_count = ref_count + 1 WHERE sha256 = ?")
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Decrements the cached reference count for a blob.
    pub async fn dec_ref(&self, hash: &str) -> Result<()> {
        sqlx::query("UPDATE parquet SET ref_count = MAX(ref_count - 1, 0) WHERE sha256 = ?")
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    fn file_path(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.parquet"))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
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
            .collect();
        assert_eq!(files.len(), 1);
    }

    #[tokio::test]
    async fn gc_removes_unreferenced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let store = ParquetStore::new(dir.path(), pool.clone())
            .await
            .expect("store");
        let hash = store.put(b"orphan", None).await.expect("put");
        // ref_count defaults to 0 -> GC removes it.
        let deleted = store.gc().await.expect("gc");
        assert_eq!(deleted, 1);
        let result = store.get(&hash).await;
        assert!(matches!(result, Err(DbError::NotFound(_))));
    }
}
