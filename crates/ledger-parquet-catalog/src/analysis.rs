//! Path and record storage for analysis results (ADR-024 decision five).
//!
//! Analysis outputs are the fourth kind of parquet artifact under `.ledger/`,
//! alongside extraction batches, diff results and query results. The storage
//! layer (paths, manifest load, listing, reference tracking, retention) lives
//! here so `referenced_by_analysis` matches the same pattern as
//! `referenced_by_diff` / `referenced_by_query` and the catalog never calls
//! back into the workbench.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ledger_types::{AnalysisInput, AnalysisRecord, TableRef};

use super::{read_json_required, CatalogError, MANIFEST_FILE};

pub const ANALYSES_DIR: &str = "analyses";
pub const EVIDENCE_FILE: &str = "evidence.parquet";
/// Analysis records kept per project before older ones are pruned.
pub const RETAINED_ANALYSES_PER_PROJECT: usize = 50;

fn analyses_root(project_dir: &Path) -> PathBuf {
    super::ledger_dir(project_dir).join(ANALYSES_DIR)
}

/// Directory holding one analysis record's manifest and copied artifacts.
pub fn analysis_dir(project_dir: &Path, analysis_id: &str) -> PathBuf {
    analyses_root(project_dir).join(analysis_id)
}

/// Loads one analysis record by id, rejecting traversal (ADR-014).
pub fn load_analysis(
    project_dir: &Path,
    analysis_id: &str,
) -> Result<AnalysisRecord, CatalogError> {
    super::validate_id(analysis_id)?;
    let manifest = analysis_dir(project_dir, analysis_id).join(MANIFEST_FILE);
    read_json_required(&manifest)
}

/// Lists analysis records newest first.
pub fn list_analyses(project_dir: &Path) -> Result<Vec<AnalysisRecord>, CatalogError> {
    let root = analyses_root(project_dir);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    for entry in std::fs::read_dir(&root)? {
        let manifest = entry?.path().join(MANIFEST_FILE);
        if !manifest.is_file() {
            continue;
        }
        if let Ok(record) = read_json_required::<AnalysisRecord>(&manifest) {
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
pub fn prune_analyses(project_dir: &Path) -> Result<(), CatalogError> {
    let records = list_analyses(project_dir)?;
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
        let _ = std::fs::remove_dir_all(analysis_dir(project_dir, &record.analysis_id));
    }
    Ok(())
}

/// Whether any analysis record declares this table as an input. Retention and
/// deletion use it so a batch or query an analysis consumed is never removed
/// underneath its record (ADR-016 decision six).
pub fn referenced_by_analysis(project_dir: &Path, table: &TableRef) -> Result<bool, CatalogError> {
    for record in list_analyses(project_dir)? {
        if record.inputs.iter().any(|input| {
            matches!(input, AnalysisInput::Table { table: referenced } if referenced == table)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}
