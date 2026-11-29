//! Analysis result records produced by project-defined flows (ADR-016).
//!
//! A run that is part of a task declaring `analysis` writes its result and
//! evidence Parquet to project_dir-relative paths. After the run, the control
//! plane ingests those files into `.ledger/analyses/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).

mod preview;
mod register;
mod review;
mod validate;

#[cfg(test)]
mod tests;

pub use ledger_parquet_catalog::{
    analysis_dir as dir, list_analyses as list_from_manifest, load_analysis as load_from_manifest,
    prune_analyses, referenced_by_analysis, EVIDENCE_FILE, MANIFEST_FILE, RESULT_FILE,
    RETAINED_ANALYSES_PER_PROJECT,
};
pub use preview::{preview, PREVIEW_ROWS};
pub use register::register_from_run;
pub use review::{review_entries, set_review_status, REVIEWS_FILE, REVIEW_ACTOR};
pub use validate::{params_from_spec, validate_spec, RunContext};

use std::path::Path;

use ledger_types::AnalysisRecord;

use crate::error::{data_error, DataError, ErrorCode};

/// ADR-029: lists analysis records from ledger.db. This is the default read
/// path; the legacy JSON scan lives at [`list_from_manifest`].
pub async fn list(project_dir: &Path) -> Result<Vec<AnalysisRecord>, DataError> {
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let rows = ledger_db::list_analysis_runs_db(&pool, RETAINED_ANALYSES_PER_PROJECT)
        .await
        .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(row_to_record(&row)?);
    }
    Ok(out)
}

/// Sync wrapper for blocking callers (tauri `blocking`, sync tests). Spins
/// up a short-lived runtime.
pub fn list_blocking(project_dir: &Path) -> Result<Vec<AnalysisRecord>, DataError> {
    ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move {
            let rows = ledger_db::list_analysis_runs_db(&pool, RETAINED_ANALYSES_PER_PROJECT)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                out.push(row_to_record(&row).map_err(|e| {
                    ledger_db::DbError::Other(format!("row decode: {e}"))
                })?);
            }
            Ok(out)
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// ADR-029: loads one analysis record from ledger.db. Returns
/// `Err(DataError::NotFound)` when no row exists with this id.
pub async fn load(project_dir: &Path, analysis_id: &str) -> Result<AnalysisRecord, DataError> {
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let row = match ledger_db::get_analysis_run(&pool, analysis_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return Err(data_error(
                ErrorCode::ResourceNotFound,
                format!("analysis `{analysis_id}` not found"),
            ))
        }
        Err(e) => {
            return Err(data_error(ErrorCode::Internal, format!("ledger.db: {e}")));
        }
    };
    row_to_record(&row)
}

/// Sync wrapper for blocking callers (tauri `blocking`, sync tests).
pub fn load_blocking(
    project_dir: &Path,
    analysis_id: &str,
) -> Result<AnalysisRecord, DataError> {
    let analysis_id = analysis_id.to_string();
    let err = ledger_db::run_sync(project_dir, move |pool| {
        let analysis_id = analysis_id.clone();
        Box::pin(async move {
            let row = ledger_db::get_analysis_run(&pool, &analysis_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("analysis `{analysis_id}` not found"))
                })?;
            let record = row_to_record(&row)
                .map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))?;
            Ok(record)
        })
    });
    match err {
        Ok(record) => Ok(record),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("not found") {
                Err(data_error(ErrorCode::ResourceNotFound, msg))
            } else {
                Err(data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
            }
        }
    }
}

fn row_to_record(row: &ledger_db::AnalysisRunRow) -> Result<AnalysisRecord, DataError> {
    use ledger_types::{AnalysisFlowRef, AnalysisStatus, Initiator, RecordRef, ReviewCounts};
    let flow = AnalysisFlowRef {
        name: row.flow_name.clone(),
        script_hash: row.script_hash.clone(),
        param_hash: row.param_hash.clone(),
        requires_review: row.requires_review,
    };
    let inputs = serde_json::from_value(row.inputs.clone())
        .map_err(|e| data_error(ErrorCode::Internal, format!("inputs decode: {e}")))?;
    let status = match row.status.as_str() {
        "failed" => AnalysisStatus::Failed,
        _ => AnalysisStatus::Succeeded,
    };
    let review_counts: Option<ReviewCounts> = row
        .review_counts
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let error_code = row
        .error_code
        .as_ref()
        .map(|s| serde_json::from_value(serde_json::json!(s)).unwrap_or(ErrorCode::Internal));
    let initiated_by: Initiator = serde_json::from_value(row.initiated_by.clone())
        .unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row
        .retry_of
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let schema: Option<Vec<ledger_types::ColumnSchema>> = row
        .schema
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    Ok(AnalysisRecord {
        analysis_id: row.analysis_run_id.clone(),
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
        run_id: row.run_id.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
}

/// Failure detail of one analysis attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
pub(crate) use super::failure::AttemptFailure as AnalysisFailure;
