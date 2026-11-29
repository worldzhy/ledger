//! Staging commit helper.
//!
//! ADR-029: manifest.json read/write has been removed. Records now live in
//! ledger.db; only `commit_staging` remains here because it is a pure
//! filesystem operation (rename staging -> target).

use std::fs;
use std::path::Path;

use super::{ensure_dir, CatalogError};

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
