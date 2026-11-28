//! Path and record storage for analysis results.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ledger_types::{AnalysisInput, AnalysisRecord, TableRef};

use crate::error::DataError;
use crate::store;

pub const ANALYSES_DIR: &str = "analyses";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";
pub const EVIDENCE_FILE: &str = "evidence.parquet";
/// Analysis records kept per project before older ones are pruned.
pub const RETAINED_ANALYSES_PER_PROJECT: usize = 50;

fn analyses_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(ANALYSES_DIR)
}

/// Directory holding one analysis record's manifest and copied artifacts.
pub fn dir(workspace: &Path, analysis_id: &str) -> PathBuf {
    analyses_root(workspace).join(analysis_id)
}

/// Loads one analysis record by id, rejecting traversal (ADR-014).
pub fn load(workspace: &Path, analysis_id: &str) -> Result<AnalysisRecord, DataError> {
    store::validate_id(analysis_id)?;
    let manifest = dir(workspace, analysis_id).join(MANIFEST_FILE);
    store::read_json_required(&manifest)
}

/// Lists analysis records newest first.
pub fn list(workspace: &Path) -> Result<Vec<AnalysisRecord>, DataError> {
    let root = analyses_root(workspace);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    for entry in std::fs::read_dir(&root)? {
        let manifest = entry?.path().join(MANIFEST_FILE);
        if !manifest.is_file() {
            continue;
        }
        if let Ok(record) = store::read_json_required::<AnalysisRecord>(&manifest) {
            records.push(record);
        }
    }
    records.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    Ok(records)
}

/// Removes analysis records beyond the retention bound.
///
/// A record still referenced as an input by another analysis is kept so
/// provenance never dangles. Failures are ignored: retention must not fail a
/// completed run.
pub fn prune_analyses(workspace: &Path) -> Result<(), DataError> {
    let records = list(workspace)?;
    if records.len() <= RETAINED_ANALYSES_PER_PROJECT {
        return Ok(());
    }
    let referenced: HashSet<&str> = records
        .iter()
        .flat_map(|record| record.inputs.iter())
        .filter_map(|input| match input {
            AnalysisInput::AnalysisResult { analysis_id, .. } => Some(analysis_id.as_str()),
            AnalysisInput::Table { .. } => None,
        })
        .collect();
    for record in records.iter().skip(RETAINED_ANALYSES_PER_PROJECT) {
        if referenced.contains(record.analysis_id.as_str()) {
            continue;
        }
        let _ = std::fs::remove_dir_all(dir(workspace, &record.analysis_id));
    }
    Ok(())
}

/// Whether any analysis record declares this table as an input. Retention and
/// deletion use it so a batch or query an analysis consumed is never removed
/// underneath its record (ADR-016 decision six).
pub fn referenced_by_analysis(workspace: &Path, table: &TableRef) -> Result<bool, DataError> {
    for record in list(workspace)? {
        if record.inputs.iter().any(|input| {
            matches!(input, AnalysisInput::Table { table: referenced } if referenced == table)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn existing_within(
    workspace: &Path,
    relative: &str,
) -> Result<Option<PathBuf>, DataError> {
    let resolved = store::resolve_within(workspace, relative)?;
    if resolved.is_file() {
        Ok(Some(resolved))
    } else {
        Ok(None)
    }
}
