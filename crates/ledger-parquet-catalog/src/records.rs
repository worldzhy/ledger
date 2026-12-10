//! Content validation and atomic commits into the Parquet blob store.

use std::fs;
use std::path::{Path, PathBuf};

use super::{ensure_dir, paths::parquet_file, CatalogError};

/// Keeps a newly committed blob reclaimable until its domain record is durable.
/// Reused blobs are never removed by this guard.
#[must_use = "disarm the guard after the domain record is committed"]
pub struct ParquetCommitGuard {
    project_dir: PathBuf,
    hash: String,
    path: PathBuf,
    created: bool,
    armed: bool,
}

impl ParquetCommitGuard {
    /// Keeps the blob after the surrounding multi-step commit succeeds.
    pub fn disarm(mut self) -> PathBuf {
        self.armed = false;
        self.path.clone()
    }
}

impl Drop for ParquetCommitGuard {
    fn drop(&mut self) {
        if self.armed && self.created {
            let _ = super::listing::reclaim_parquet_if_unreferenced(&self.project_dir, &self.hash);
        }
    }
}

/// Verifies `source`, atomically moves it to `parquet/<hash>.parquet`, then
/// registers the verified blob in ledger.db. Existing blobs are verified and
/// reused; the source is removed only after a successful commit.
pub fn commit_file(
    project_dir: &Path,
    source: &Path,
    hash: &str,
    row_count: Option<i64>,
) -> Result<PathBuf, CatalogError> {
    Ok(commit_file_guarded(project_dir, source, hash, row_count)?.disarm())
}

/// [`commit_file`] variant that reclaims a new blob unless the caller disarms
/// the returned guard after publishing its domain record.
pub fn commit_file_guarded(
    project_dir: &Path,
    source: &Path,
    hash: &str,
    row_count: Option<i64>,
) -> Result<ParquetCommitGuard, CatalogError> {
    let target = parquet_file(project_dir, hash)?;
    let bytes = fs::read(source)?;
    let actual = ledger_types::sha256_hex(&bytes);
    if actual != hash {
        return Err(CatalogError::InputChanged(format!(
            "parquet content hash mismatch: expected `{hash}`, found `{actual}`"
        )));
    }

    let created = !target.exists();
    if created {
        if let Some(parent) = target.parent() {
            ensure_dir(parent)?;
        }
        fs::rename(source, &target)?;
    } else {
        let target_bytes = fs::read(&target)?;
        if ledger_types::sha256_hex(&target_bytes) != hash {
            return Err(CatalogError::InputChanged(
                "committed parquet no longer matches its hash".to_string(),
            ));
        }
        fs::remove_file(source)?;
    }

    let project = project_dir.to_path_buf();
    let guard = ParquetCommitGuard {
        project_dir: project.clone(),
        hash: hash.to_string(),
        path: target,
        created,
        armed: true,
    };
    let project_for_store = project.clone();
    let hash_owned = hash.to_string();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            let store = ledger_db::ParquetStore::new(&project_for_store, pool).await?;
            store.index(&hash_owned, row_count).await?;
            Ok(())
        })
    })
    .map_err(|error| CatalogError::Conflict(format!("ledger.db: {error}")))?;
    Ok(guard)
}

/// Commits the single `.parquet` file inside a staging directory and removes
/// the directory after success.
pub fn commit_staging(
    project_dir: &Path,
    staging: &Path,
    hash: &str,
    row_count: Option<i64>,
) -> Result<PathBuf, CatalogError> {
    let source = find_parquet_file(staging)?;
    let target = commit_file(project_dir, &source, hash, row_count)?;
    let _ = fs::remove_dir(staging);
    Ok(target)
}

/// Finds the single `.parquet` file inside a staging directory.
fn find_parquet_file(staging: &Path) -> Result<PathBuf, CatalogError> {
    let mut found: Option<PathBuf> = None;
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("parquet") {
            if found.is_some() {
                return Err(CatalogError::Conflict(
                    "staging directory must contain exactly one parquet file".to_string(),
                ));
            }
            found = Some(path);
        }
    }
    found.ok_or_else(|| CatalogError::Conflict("staging directory has no parquet file".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_index_reclaims_a_newly_renamed_blob() {
        let directory = tempfile::tempdir().expect("tempdir");
        let project = directory.path();
        let source = project.join("source.parquet");
        let bytes = b"new parquet bytes";
        fs::write(&source, bytes).expect("source");
        let hash = ledger_types::sha256_hex(bytes);
        ledger_db::run_sync(project, move |pool| {
            Box::pin(async move {
                sqlx::query(
                    "CREATE TRIGGER reject_parquet_index BEFORE INSERT ON parquet
                     BEGIN SELECT RAISE(ABORT, 'index blocked'); END",
                )
                .execute(&pool)
                .await?;
                Ok(())
            })
        })
        .expect("reject index");

        commit_file(project, &source, &hash, None).expect_err("index failure");

        assert!(!parquet_file(project, &hash).expect("path").exists());
    }

    #[test]
    fn failed_index_preserves_a_reused_blob() {
        let directory = tempfile::tempdir().expect("tempdir");
        let project = directory.path();
        let bytes = b"shared parquet bytes";
        let hash = ledger_types::sha256_hex(bytes);
        let first = project.join("first.parquet");
        fs::write(&first, bytes).expect("first source");
        commit_file(project, &first, &hash, None).expect("first commit");
        ledger_db::run_sync(project, move |pool| {
            Box::pin(async move {
                sqlx::query(
                    "CREATE TRIGGER reject_parquet_reindex BEFORE UPDATE ON parquet
                     BEGIN SELECT RAISE(ABORT, 'reindex blocked'); END",
                )
                .execute(&pool)
                .await?;
                Ok(())
            })
        })
        .expect("reject reindex");
        let second = project.join("second.parquet");
        fs::write(&second, bytes).expect("second source");

        commit_file(project, &second, &hash, None).expect_err("reindex failure");

        let target = parquet_file(project, &hash).expect("path");
        assert_eq!(fs::read(target).expect("shared blob"), bytes);
    }
}
