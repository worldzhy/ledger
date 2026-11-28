//! Manifest read/write for the four artifact kinds.

use std::fs;
use std::path::Path;

use ledger_types::{DiffRecord, ExtractionRecord, ExtractionStatus, QueryRecord};

use super::{ensure_dir, read_json_required, write_json, CatalogError, MANIFEST_FILE};

/// Moves a finished staging directory into its immutable location.
pub fn commit_staging(staging: &Path, target: &Path) -> Result<(), CatalogError> {
    if target.exists() {
        return Err(CatalogError::Conflict(
            "target batch already exists".to_string(),
        ));
    }
    if let Some(parent) = target.parent() {
        ensure_dir(parent)?;
    }
    fs::rename(staging, target)?;
    Ok(())
}

pub fn write_extraction_manifest(
    directory: &Path,
    record: &ExtractionRecord,
) -> Result<(), CatalogError> {
    write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_extraction_manifest(directory: &Path) -> Result<ExtractionRecord, CatalogError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(CatalogError::Conflict(
            "extraction batch has no manifest".to_string(),
        ));
    }
    read_json_required(&path)
}

pub fn extraction_is_visible(directory: &Path) -> bool {
    read_extraction_manifest(directory)
        .map(|record| record.status == ExtractionStatus::Committed)
        .unwrap_or(false)
}

pub fn write_diff_manifest(directory: &Path, record: &DiffRecord) -> Result<(), CatalogError> {
    write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_diff_manifest(directory: &Path) -> Result<DiffRecord, CatalogError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(CatalogError::Conflict(
            "diff record has no manifest".to_string(),
        ));
    }
    read_json_required(&path)
}

pub fn write_query_manifest(directory: &Path, record: &QueryRecord) -> Result<(), CatalogError> {
    write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_query_manifest(directory: &Path) -> Result<QueryRecord, CatalogError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(CatalogError::Conflict(
            "query record has no manifest".to_string(),
        ));
    }
    read_json_required(&path)
}
