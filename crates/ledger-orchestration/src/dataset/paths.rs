use std::path::{Path, PathBuf};

use crate::error::{data_error, DataError, ErrorCode};
use crate::store;

pub fn connections_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("connections")
}

pub fn connection_dir(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(connection_id)?;
    Ok(connections_root(workspace).join(connection_id))
}

pub fn catalog_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(workspace, connection_id)?.join("catalog.json"))
}

pub fn watermarks_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(workspace, connection_id)?.join("watermarks.json"))
}

pub fn extractions_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("extractions")
}

/// Encodes a resource name into one path segment.
///
/// Canonical names may contain `/`, `:` and `.`; the first two are not usable
/// inside a single segment, and `.`/`..` would escape the tree. Everything
/// outside `[A-Za-z0-9._-]` becomes `%XX`.
pub fn encode_resource(resource: &str) -> Result<String, DataError> {
    if resource.is_empty() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "resource name must not be empty",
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
    workspace: &Path,
    connection_id: &str,
    resource: &str,
    extraction_id: &str,
) -> Result<PathBuf, DataError> {
    store::validate_id(connection_id)?;
    store::validate_id(extraction_id)?;
    Ok(extractions_root(workspace)
        .join(connection_id)
        .join(encode_resource(resource)?)
        .join(extraction_id))
}

pub fn extraction_staging_dir(workspace: &Path, extraction_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(extraction_id)?;
    Ok(extractions_root(workspace)
        .join("_staging")
        .join(extraction_id))
}

pub fn diffs_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("diffs")
}

pub fn diff_dir(workspace: &Path, diff_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(diff_id)?;
    Ok(diffs_root(workspace).join(diff_id))
}

pub fn diff_staging_dir(workspace: &Path, diff_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(diff_id)?;
    Ok(diffs_root(workspace).join("_staging").join(diff_id))
}

pub fn queries_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("queries")
}

pub fn query_dir(workspace: &Path, query_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(query_id)?;
    Ok(queries_root(workspace).join(query_id))
}

pub fn query_staging_dir(workspace: &Path, query_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(query_id)?;
    Ok(queries_root(workspace).join("_staging").join(query_id))
}

/// Root holding approval snapshots for dry-run passes that have not executed
/// yet (ADR-019 decision four, first gate).
pub fn write_back_pending_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("write-back-pending")
}

/// One dry-run approval snapshot file, keyed by the extraction batch id.
/// The extraction id is the natural identity shared by the dry-run pass and
/// the later execute pass: both read the same processed batch directory, and
/// the extraction id is its parent directory name — no extra id to thread
/// through the plan or remember across calls.
pub fn write_back_pending_file(
    workspace: &Path,
    extraction_id: &str,
) -> Result<PathBuf, DataError> {
    store::validate_id(extraction_id)?;
    Ok(write_back_pending_root(workspace).join(format!("{extraction_id}.json")))
}

/// `<UTC timestamp>-<6 hex>`, used for extraction, diff and query identities.
pub fn new_record_id() -> String {
    use chrono::Utc;
    use uuid::Uuid;
    let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{timestamp}-{}", &suffix[..6])
}
