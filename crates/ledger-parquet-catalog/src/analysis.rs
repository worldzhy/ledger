//! Path and record storage for analysis results (ADR-024 decision five).
//!
//! ADR-029 2026-12-01 revision: analysis records now live in `task_run`
//! rows with `phase = 'exploring'`; the on-disk directory
//! `.ledger/analyses/<id>/` holds only the copied parquet shards
//! (`result.parquet` / `evidence.parquet`). These helpers thin-wrap the DB
//! so callers (retention, reference checking) do not need to know about the
//! split.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ledger_types::{AnalysisInput, AnalysisRecord, DatasetRef};

use super::{validate_id, CatalogError};
pub const ANALYSES_DIR: &str = "analyses";
pub const EVIDENCE_FILE: &str = "evidence.parquet";
/// Analysis records kept per project before older ones are pruned.
pub const RETAINED_ANALYSES_PER_PROJECT: usize = 50;

fn analyses_root(project_dir: &Path) -> PathBuf {
    super::ledger_dir(project_dir).join(ANALYSES_DIR)
}

/// Directory holding one analysis record's copied parquet artifacts.
pub fn analysis_dir(project_dir: &Path, analysis_id: &str) -> PathBuf {
    analyses_root(project_dir).join(analysis_id)
}

fn db_error(error: ledger_db::DbError) -> CatalogError {
    CatalogError::Conflict(format!("ledger.db: {error}"))
}

/// Loads one analysis record (an exploring-phase task_run) by id from
/// ledger.db, rejecting traversal.
pub fn load_analysis(
    project_dir: &Path,
    analysis_id: &str,
) -> Result<AnalysisRecord, CatalogError> {
    validate_id(analysis_id)?;
    let analysis_id = analysis_id.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        let analysis_id = analysis_id.clone();
        Box::pin(async move {
            let row = ledger_db::get_task_run(&pool, &analysis_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("analysis `{analysis_id}` not found"))
                })?;
            row_to_record(&row).map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))
        })
    })
    .map_err(db_error)
}

/// Lists analysis records (exploring-phase task_runs) newest first, sourced
/// from ledger.db.
pub fn list_analyses(project_dir: &Path) -> Result<Vec<AnalysisRecord>, CatalogError> {
    ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move {
            let rows = ledger_db::list_task_runs_by_phase(
                &pool,
                "exploring",
                RETAINED_ANALYSES_PER_PROJECT * 2,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                out.push(
                    row_to_record(&row)
                        .map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))?,
                );
            }
            Ok(out)
        })
    })
    .map_err(db_error)
}

/// Removes analysis records beyond the retention bound.
///
/// A record still referenced as an input by another analysis is kept so
/// provenance never dangles — both when a record cites a prior analysis record
/// directly and when a DAG transform cites its upstream product as a
/// [`DatasetRef::TransformResult`] table (ADR-038). Failures are ignored:
/// retention must not fail a completed run.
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
            AnalysisInput::Table {
                table: DatasetRef::TransformResult { transform_id, .. },
            } => Some(transform_id.as_str()),
            AnalysisInput::Table { .. } => None,
        })
        .collect();
    // Newest-first ordering (list_analyses already sorts by started_at desc).
    for record in records.iter().skip(RETAINED_ANALYSES_PER_PROJECT) {
        if referenced.contains(record.analysis_id.as_str()) {
            continue;
        }
        let _ = std::fs::remove_dir_all(analysis_dir(project_dir, &record.analysis_id));
        let id = record.analysis_id.clone();
        let _ = ledger_db::run_sync(project_dir, move |pool| {
            let id = id.clone();
            Box::pin(async move {
                let _ = ledger_db::delete_task_run(&pool, &id).await;
                Ok(())
            })
        });
    }
    Ok(())
}

/// Whether any analysis record declares this table as an input. Retention and
/// deletion use it so a batch or query an analysis consumed is never removed
/// underneath its record (ADR-016 decision six).
pub fn referenced_by_analysis(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<bool, CatalogError> {
    for record in list_analyses(project_dir)? {
        if record.inputs.iter().any(|input| {
            matches!(input, AnalysisInput::Table { table: referenced } if referenced == table)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Converts a ledger.db `task_run` row (exploring phase) back into the
/// workspace record. Kept here so the catalog crate can read analyses
/// without pulling the workspace crate in.
fn row_to_record(row: &ledger_db::TaskRunRow) -> Result<AnalysisRecord, String> {
    use ledger_types::{AnalysisFlowRef, AnalysisStatus, Initiator, RecordRef, ReviewCounts};
    let flow = AnalysisFlowRef {
        name: row.flow_name.clone().unwrap_or_default(),
        script_hash: row.script_hash.clone().unwrap_or_default(),
        param_hash: row.param_hash.clone().unwrap_or_default(),
        requires_review: row.requires_review.unwrap_or(false),
    };
    let inputs: Vec<AnalysisInput> = row
        .inputs
        .as_ref()
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let status = match row.status.as_str() {
        "failed" => AnalysisStatus::Failed,
        _ => AnalysisStatus::Succeeded,
    };
    let review_counts: Option<ReviewCounts> = row
        .review_counts
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let error_code = row.error_code.as_ref().map(|s| {
        serde_json::from_value(serde_json::json!(s)).unwrap_or(ledger_types::ErrorCode::Internal)
    });
    let initiated_by: Initiator = row
        .initiated_by
        .clone()
        .as_object()
        .map(|m| serde_json::from_value(serde_json::Value::Object(m.clone())))
        .unwrap_or_else(|| Ok(Initiator::Manual))
        .unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row
        .retry_of
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let schema: Option<Vec<ledger_types::ColumnSchema>> = row
        .schema
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let started_at = row.started_at.clone();
    let finished_at = row
        .finished_at
        .clone()
        .unwrap_or_else(|| row.started_at.clone());
    Ok(AnalysisRecord {
        analysis_id: row.task_run_id.clone(),
        flow,
        inputs,
        schema,
        row_count: row.row_count.map(|n| n as u64),
        result_ref: row.result_ref.clone(),
        result_hash: row.result_hash.clone(),
        semantic_hash: row.semantic_hash.clone(),
        evidence_ref: row.evidence_ref.clone(),
        review_counts,
        status,
        error_code,
        initiated_by,
        retry_of,
        run_id: None,
        started_at,
        finished_at,
    })
}
