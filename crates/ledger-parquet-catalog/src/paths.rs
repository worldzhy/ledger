//! Canonical paths under `.ledger/` (ADR-032).
//!
//! Two top-level kinds, kept on separate axes:
//!
//! - `parquet/` — immutable, content-addressed final artifacts. A file's
//!   location is its hash; business layers reference artifacts by their IDs
//!   (extraction/diff/query/backup IDs) recorded in ledger.db, and the
//!   parquet catalog resolves ID -> hash -> file internally.
//! - `tmp/` — intermediate, not-yet-finalized artifacts. Staging writes go
//!   here; once the content hash is known, `commit_staging` renames the file
//!   into `parquet/<hash>.parquet`. Crash leftovers are safe to delete.

use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

use super::{ledger_dir, validate_entry_name, CatalogError};

/// Root of the content-addressed parquet blob store.
pub fn parquet_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("parquet")
}

/// One content-addressed parquet file: `.ledger/parquet/<hash>.parquet`.
///
/// `hash` is the complete lowercase SHA-256 recorded in ledger.db. The catalog
/// owns this layout; callers must not compose paths under `parquet/` themselves.
pub fn parquet_file(project_dir: &Path, hash: &str) -> Result<PathBuf, CatalogError> {
    validate_entry_name(hash)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CatalogError::InvalidId(hash.to_string()));
    }
    Ok(parquet_root(project_dir).join(format!("{hash}.parquet")))
}

/// Root of the scratch area for not-yet-finalized artifacts.
pub fn tmp_root(project_dir: &Path) -> PathBuf {
    parquet_root(project_dir).join("tmp")
}

pub fn extraction_staging_dir(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_entry_name(extraction_id)?;
    Ok(tmp_root(project_dir)
        .join("extractions")
        .join(extraction_id))
}

pub fn diff_staging_dir(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    validate_entry_name(diff_id)?;
    Ok(tmp_root(project_dir).join("diffs").join(diff_id))
}

pub fn query_staging_dir(project_dir: &Path, query_id: &str) -> Result<PathBuf, CatalogError> {
    validate_entry_name(query_id)?;
    Ok(tmp_root(project_dir).join("queries").join(query_id))
}

pub fn transform_staging_dir(
    project_dir: &Path,
    transform_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_entry_name(transform_id)?;
    Ok(tmp_root(project_dir).join("transforms").join(transform_id))
}

pub fn review_staging_dir(project_dir: &Path, transform_id: &str) -> Result<PathBuf, CatalogError> {
    validate_entry_name(transform_id)?;
    Ok(tmp_root(project_dir).join("reviewed").join(transform_id))
}

/// `<UTC timestamp>-<6 hex>`, used for extraction, diff and query identities.
pub fn new_record_id() -> String {
    let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{timestamp}-{}", &suffix[..6])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parquet_file_is_content_addressed() {
        let hash = "a".repeat(64);
        let path = parquet_file(Path::new("/work"), &hash).unwrap();
        assert_eq!(
            path,
            Path::new("/work/.ledger/parquet").join(format!("{hash}.parquet"))
        );
    }

    #[test]
    fn staging_lives_under_tmp() {
        let staging = extraction_staging_dir(Path::new("/work"), "ext-1").unwrap();
        assert_eq!(
            staging,
            Path::new("/work/.ledger/parquet/tmp/extractions/ext-1")
        );
    }

    #[test]
    fn validate_entry_name_rejects_traversal() {
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("../etc").is_err());
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name("abc").is_ok());
    }
}
