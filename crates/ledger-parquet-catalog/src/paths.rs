//! Canonical paths for the four parquet artifact kinds under `.ledger/`.

use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

use super::{ledger_dir, validate_id, CatalogError};

pub fn extractions_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("extractions")
}

/// Encodes a resource name into one path segment.
///
/// Canonical names may contain `/`, `:` and `.`; the first two are not usable
/// inside a single segment, and `.`/`..` would escape the tree. Everything
/// outside `[A-Za-z0-9._-]` becomes `%XX`.
pub fn encode_resource(resource: &str) -> Result<String, CatalogError> {
    if resource.is_empty() {
        return Err(CatalogError::Conflict(
            "resource name must not be empty".to_string(),
        ));
    }
    if resource == "." || resource == ".." {
        return Ok(resource.replace('.', "%2E"));
    }
    let mut encoded = String::with_capacity(resource.len());
    for byte in resource.bytes() {
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
        if plain {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(encoded)
}

pub fn extraction_dir(
    project_dir: &Path,
    connection_id: &str,
    resource: &str,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_id(connection_id)?;
    validate_id(extraction_id)?;
    Ok(extractions_root(project_dir)
        .join(connection_id)
        .join(encode_resource(resource)?)
        .join(extraction_id))
}

pub fn extraction_staging_dir(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_id(extraction_id)?;
    Ok(extractions_root(project_dir)
        .join("_staging")
        .join(extraction_id))
}

pub fn diffs_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("diffs")
}

pub fn diff_dir(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(diff_id)?;
    Ok(diffs_root(project_dir).join(diff_id))
}

pub fn diff_staging_dir(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(diff_id)?;
    Ok(diffs_root(project_dir).join("_staging").join(diff_id))
}

pub fn queries_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("queries")
}

pub fn query_dir(project_dir: &Path, query_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(query_id)?;
    Ok(queries_root(project_dir).join(query_id))
}

pub fn query_staging_dir(project_dir: &Path, query_id: &str) -> Result<PathBuf, CatalogError> {
    validate_id(query_id)?;
    Ok(queries_root(project_dir).join("_staging").join(query_id))
}

/// Root holding approval snapshots for dry-run passes that have not executed
/// yet (ADR-019 decision four, first gate).
pub fn write_back_pending_root(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("write-back-pending")
}

/// One dry-run approval snapshot file, keyed by the extraction batch id.
pub fn write_back_pending_file(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<PathBuf, CatalogError> {
    validate_id(extraction_id)?;
    Ok(write_back_pending_root(project_dir).join(format!("{extraction_id}.json")))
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
    fn encode_resource_escapes_separators() {
        assert_eq!(encode_resource("orders").unwrap(), "orders");
        assert_eq!(encode_resource("sales/orders").unwrap(), "sales%2Forders");
        assert_eq!(encode_resource(".").unwrap(), "%2E");
        assert_eq!(
            encode_resource("").unwrap_err().to_string(),
            "conflict: resource name must not be empty"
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
