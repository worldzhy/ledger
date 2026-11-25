use std::fs;
use std::path::Path;

use ledger_core::{DiffRecord, ExtractionRecord, ExtractionStatus, QueryRecord};

use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

use super::MANIFEST_FILE;

/// Moves a finished staging directory into its immutable location.
pub fn commit_staging(staging: &Path, target: &Path) -> Result<(), ToolError> {
    if target.exists() {
        return Err(data_error(
            ErrorCode::WriteConflict,
            "target batch already exists",
        ));
    }
    if let Some(parent) = target.parent() {
        store::ensure_dir(parent)?;
    }
    fs::rename(staging, target)?;
    Ok(())
}

pub fn write_extraction_manifest(
    directory: &Path,
    record: &ExtractionRecord,
) -> Result<(), ToolError> {
    store::write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_extraction_manifest(directory: &Path) -> Result<ExtractionRecord, ToolError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "extraction batch has no manifest",
        ));
    }
    store::read_json_required(&path)
}

pub fn extraction_is_visible(directory: &Path) -> bool {
    read_extraction_manifest(directory)
        .map(|record| record.status == ExtractionStatus::Committed)
        .unwrap_or(false)
}

pub fn write_diff_manifest(directory: &Path, record: &DiffRecord) -> Result<(), ToolError> {
    store::write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_diff_manifest(directory: &Path) -> Result<DiffRecord, ToolError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no manifest",
        ));
    }
    store::read_json_required(&path)
}

pub fn write_query_manifest(directory: &Path, record: &QueryRecord) -> Result<(), ToolError> {
    store::write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_query_manifest(directory: &Path) -> Result<QueryRecord, ToolError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "query record has no manifest",
        ));
    }
    store::read_json_required(&path)
}
