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

use super::{ledger_dir, validate_id, CatalogError};

/// Root of the content-addressed parquet blob store.
pub fn parquet_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("parquet")
}

/// One content-addressed parquet file: `.ledger/parquet/<hash>.parquet`.
///
/// `hash` is the hex digest (any prefix length the caller recorded in
/// ledger.db). The catalog owns this layout; callers must not compose paths
/// under `parquet/` themselves.
pub fn parquet_file(project_dir: &Path, hash: &str) -> Result<PathBuf, CatalogError> {
    validate_id(hash)?;
    Ok(parquet_root(project_dir).join(format!("{hash}.parquet")))
}

/// Root of the scratch area for not-yet-finalized artifacts.
pub fn tmp_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("tmp")
}

pub fn extraction_staging_dir(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_id(extraction_id)?;
    Ok(tmp_root(project_dir)
        .join("extractions")
        .join(extraction_id))
}

pub fn diff_staging_dir(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(diff_id)?;
    Ok(tmp_root(project_dir).join("diffs").join(diff_id))
}

pub fn query_staging_dir(project_dir: &Path, query_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(query_id)?;
    Ok(tmp_root(project_dir).join("queries").join(query_id))
}

/// Root holding approval snapshots for dry-run passes that have not executed
/// yet (ADR-019 decision four, first gate). JSON, not parquet.
pub fn deliver_pending_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("deliver-pending")
}

/// One dry-run approval snapshot file, keyed by the extraction batch id.
pub fn deliver_pending_file(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_id(extraction_id)?;
    Ok(deliver_pending_root(project_dir).join(format!("{extraction_id}.json")))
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
        let path = parquet_file(Path::new("/work"), "abc123").unwrap();
        assert_eq!(
            path,
            Path::new("/work/.ledger/parquet/abc123.parquet")
        );
    }

    #[test]
    fn staging_lives_under_tmp() {
        let staging = extraction_staging_dir(Path::new("/work"), "ext-1").unwrap();
        assert_eq!(
            staging,
            Path::new("/work/.ledger/tmp/extractions/ext-1")
        );
    }

    #[test]
    fn validate_id_rejects_traversal() {
        assert!(validate_id("..").is_err());
        assert!(validate_id("../etc").is_err());
        assert!(validate_id("").is_err());
        assert!(validate_id("abc").is_ok());
    }
}
