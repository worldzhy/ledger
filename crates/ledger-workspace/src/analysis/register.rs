//! Registration and ingestion of analysis results.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use ledger_types::{
    AnalysisAttempt, AnalysisFlowRef, AnalysisInput, AnalysisRecord, AnalysisStatus, ColumnSchema,
    Initiator, LogicalType, ReviewCounts, ReviewStatus, ScalarValue, TaskAnalysisSpec,
    REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};
use sha2::{Digest, Sha256};

use super::validate::{validate_inputs, RunContext};
use super::{dir, prune_analyses, AnalysisFailure, EVIDENCE_FILE};
use crate::error::{WorkspaceError, ErrorCode};
use crate::store;

const RESULT_FILE: &str = "result.parquet";

fn existing_within(project_dir: &Path, relative: &str) -> Result<Option<PathBuf>, WorkspaceError> {
    let resolved = store::resolve_within(project_dir, relative)?;
    if resolved.is_file() {
        Ok(Some(resolved))
    } else {
        Ok(None)
    }
}

/// Persists a built record, copying its result and evidence files into the
/// analysis directory, enforcing the reviewable-result contract and
/// recomputing content hashes.
///
/// Returns the attempt so a caller can surface the human-readable failure
/// detail that the manifest does not store.
fn register(
    project_dir: &Path,
    mut record: AnalysisRecord,
    result_source: Option<&Path>,
    evidence_source: Option<&Path>,
) -> Result<AnalysisAttempt, WorkspaceError> {
    store::validate_id(&record.analysis_id)?;
    let target = dir(project_dir, &record.analysis_id);
    store::ensure_dir(&target)?;

    if let Some(source) = result_source {
        std::fs::copy(source, target.join(RESULT_FILE))?;
        record.result_ref = Some(RESULT_FILE.to_string());
    }
    if let Some(source) = evidence_source {
        std::fs::copy(source, target.join(EVIDENCE_FILE))?;
        record.evidence_ref = Some(EVIDENCE_FILE.to_string());
    }

    // A reviewable result must carry stable row ids and per-row evidence before
    // any row may leave `pending` (ADR-016 decisions four and six). A flow that
    // violates the contract yields no reviewable record at all.
    let mut message = None;
    if record.status == AnalysisStatus::Succeeded && record.flow.requires_review {
        match prepare_reviewable(&target) {
            Ok(counts) => record.review_counts = Some(counts),
            Err(failure) => {
                record.status = AnalysisStatus::Failed;
                record.error_code = Some(failure.code);
                record.result_ref = None;
                record.evidence_ref = None;
                record.review_counts = None;
                record.semantic_hash = None;
                message = Some(failure.message);
                for name in [RESULT_FILE, EVIDENCE_FILE] {
                    let _ = std::fs::remove_file(target.join(name));
                }
            }
        }
    }

    if let Some(result_ref) = &record.result_ref {
        let path = target.join(result_ref);
        record.schema = ledger_parquet_io::read_schema(&path).ok();
        record.row_count = ledger_parquet_io::num_rows(&path).ok();
        record.result_hash = Some(store::hash_file(&path)?);
    }

    // ADR-029: no more manifest.json — the record lives in ledger.db.
    // The parquet shards still live under `.ledger/analyses/<id>/`.
    mirror_to_db(project_dir, &record, &target)?;
    Ok(AnalysisAttempt { record, message })
}

/// ADR-029: mirrors the analysis record into ledger.db. Source of truth.
/// Failure here is fatal — the registration does not commit without it.
fn mirror_to_db(
    project_dir: &Path,
    record: &AnalysisRecord,
    target: &Path,
) -> Result<(), WorkspaceError> {
    use crate::error::workspace_error;
    let record = record.clone();
    let target = target.to_path_buf();
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ParquetStore::new(&project_dir, pool.clone())
                .await
                .map_err(|e| ledger_db::DbError::Other(format!("parquet store: {e}")))?;
            // Touch result.parquet index row if present.
            if let (Some(hash), Some(row_count)) = (&record.result_hash, record.row_count) {
                let size = std::fs::metadata(target.join("result.parquet"))
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                store
                    .touch_index(hash, size, Some(row_count as i64))
                    .await
                    .map_err(|e| ledger_db::DbError::Other(format!("touch result: {e}")))?;
            }
            // Compute evidence.parquet hash + touch its index row if present.
            let evidence_blob = record.evidence_ref.as_ref().and_then(|rel| {
                let path = target.join(rel);
                let bytes = std::fs::read(&path).ok()?;
                let hash = store::sha256_hex(&bytes);
                Some((hash, bytes.len() as i64, path))
            });
            let evidence_hash_value = match &evidence_blob {
                Some((hash, size, path)) => {
                    let row_count = ledger_parquet_io::num_rows(path).ok().map(|n| n as i64);
                    store
                        .touch_index(hash, *size, row_count)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(format!("touch evidence: {e}")))?;
                    Some(hash.clone())
                }
                None => None,
            };
            let row = ledger_db::TaskRunRow {
                task_run_id: record.analysis_id.clone(),
                task_id: None,
                phase: "exploring".to_string(),
                status: format!("{:?}", record.status).to_lowercase(),
                inputs: Some(
                    serde_json::to_value(&record.inputs)
                        .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                ),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                retry_of: record
                    .retry_of
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                started_at: record.started_at.clone(),
                finished_at: Some(record.finished_at.clone()),
                error_code: record.error_code.map(|c| format!("{:?}", c).to_lowercase()),
                flow_name: Some(record.flow.name.clone()),
                script_hash: Some(record.flow.script_hash.clone()),
                param_hash: Some(record.flow.param_hash.clone()),
                requires_review: Some(record.flow.requires_review),
                schema: record
                    .schema
                    .as_ref()
                    .and_then(|s| serde_json::to_value(s).ok()),
                row_count: record.row_count.map(|n| n as i64),
                result_hash: record.result_hash.clone(),
                semantic_hash: record.semantic_hash.clone(),
                evidence_hash: evidence_hash_value,
                result_ref: record.result_ref.clone(),
                evidence_ref: record.evidence_ref.clone(),
                review_counts: record
                    .review_counts
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                plan: None,
                approved_row_impact: None,
                rerun_row_impact: None,
                second_gate_passed: None,
                written_rows: None,
                reconciliation: None,
                dag_state: None,
                source_ref: None,
            };
            ledger_db::insert_task_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Enforces the reviewable-result contract on the copied files and appends the
/// reserved status column initialized to `pending`.
fn prepare_reviewable(target: &Path) -> Result<ReviewCounts, AnalysisFailure> {
    let result_path = target.join(RESULT_FILE);
    let (columns, rows) = ledger_parquet_io::read_table(&result_path)
        .map_err(|error| AnalysisFailure::new(ErrorCode::InvalidRequest, error.to_string()))?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| {
            AnalysisFailure::new(
                ErrorCode::InvalidRequest,
                format!("reviewable result is missing the {REVIEW_ROW_ID_COLUMN} column"),
            )
        })?;

    let mut ids: HashSet<String> = HashSet::new();
    for (offset, row) in rows.iter().enumerate() {
        let id = row_id_of(row, id_index).ok_or_else(|| {
            AnalysisFailure::new(
                ErrorCode::InvalidRequest,
                format!("row {} has no {REVIEW_ROW_ID_COLUMN}", offset + 1),
            )
        })?;
        if !ids.insert(id.to_string()) {
            return Err(AnalysisFailure::new(
                ErrorCode::DuplicateKey,
                format!("duplicate {REVIEW_ROW_ID_COLUMN}: {id}"),
            ));
        }
    }

    let evidence_path = target.join(EVIDENCE_FILE);
    if !evidence_path.is_file() {
        return Err(AnalysisFailure::new(
            ErrorCode::ResourceNotFound,
            "reviewable result requires an evidence file",
        ));
    }
    let (evidence_columns, evidence_rows) =
        ledger_parquet_io::read_table(&evidence_path).map_err(|error| {
            AnalysisFailure::new(ErrorCode::InvalidRequest, format!("evidence: {error}"))
        })?;
    let evidence_index = evidence_columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| {
            AnalysisFailure::new(
                ErrorCode::InvalidRequest,
                format!("evidence is missing the {REVIEW_ROW_ID_COLUMN} column"),
            )
        })?;
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    for id in &ids {
        if !covered.contains(id.as_str()) {
            return Err(AnalysisFailure::new(
                ErrorCode::ResourceNotFound,
                format!("no evidence row for {id}"),
            ));
        }
    }

    let mut review_columns = columns;
    review_columns.push(ColumnSchema {
        name: REVIEW_STATUS_COLUMN.to_string(),
        logical_type: LogicalType::String,
        nullable: false,
    });
    let mut pending = rows;
    let label = ReviewStatus::Pending.label().to_string();
    for row in &mut pending {
        row.push(Some(ScalarValue::String(label.clone())));
    }
    write_table(&result_path, &review_columns, &pending)
        .map_err(|error| AnalysisFailure::new(ErrorCode::Internal, error))?;

    Ok(ReviewCounts {
        pending: pending.len() as u64,
        accepted: 0,
        rejected: 0,
        deferred: 0,
    })
}

/// Rewrites a Parquet table through a sibling file so readers never observe a
/// partially written result.
pub(super) fn write_table(
    path: &Path,
    columns: &[ColumnSchema],
    rows: &[ledger_parquet_io::Row],
) -> Result<(), String> {
    let batch =
        ledger_parquet_io::record_batch(columns, rows).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("parquet.tmp");
    let mut sink =
        ledger_parquet_io::BatchSink::create(&tmp, columns).map_err(|e| e.to_string())?;
    sink.write(&batch).map_err(|error| error.to_string())?;
    sink.finish().map_err(|error| error.to_string())?;
    std::fs::rename(&tmp, path).map_err(|error| error.to_string())
}

pub(super) fn row_id_of(row: &[Option<ScalarValue>], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Some(ScalarValue::String(id))) if !id.is_empty() => Some(id),
        _ => None,
    }
}

/// Builds and persists an analysis attempt from a task-declared flow spec and
/// a completed run (ADR-016 decisions two and three).
///
/// `command` is the executed command line, used together with
/// `spec.implementation_paths` to compute the flow version hash.
pub fn register_from_run(
    project_dir: &Path,
    spec: &TaskAnalysisSpec,
    command: &str,
    run: RunContext<'_>,
    params: &BTreeMap<String, String>,
) -> Result<AnalysisAttempt, WorkspaceError> {
    // The run outcome is checked first: an unclean run leaves no trustworthy
    // outputs to validate.
    let mut failure = run_failure(&run);
    let script_hash = match script_hash(project_dir, command, spec) {
        Ok(hash) => hash,
        Err(error) => {
            if failure.is_none() {
                failure = Some(error);
            }
            store::sha256_hex(command.as_bytes())
        }
    };
    let flow = AnalysisFlowRef {
        name: spec.name.clone(),
        script_hash,
        param_hash: param_hash(params),
        requires_review: spec.requires_review,
    };

    // A run may declare the inputs it consumed via a project_dir-relative JSON
    // manifest. The control plane validates every ref (existence + hash where
    // the variant carries one); any failure voids the result's integrity
    // (ADR-016 stage 3, decision six).
    let inputs = if failure.is_none() {
        match &spec.inputs_path {
            Some(relative) => match read_input_manifest(project_dir, relative) {
                Ok(parsed) => match validate_inputs(project_dir, &parsed) {
                    Ok(()) => parsed,
                    Err(error) => {
                        failure = Some(error);
                        Vec::new()
                    }
                },
                Err(error) => {
                    failure = Some(error);
                    Vec::new()
                }
            },
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let status = if failure.is_none() {
        AnalysisStatus::Succeeded
    } else {
        AnalysisStatus::Failed
    };
    let result_source = if status == AnalysisStatus::Succeeded {
        existing_within(project_dir, &spec.result_path)?
    } else {
        None
    };
    let evidence_source = if status == AnalysisStatus::Succeeded {
        match &spec.evidence_path {
            Some(relative) => existing_within(project_dir, relative)?,
            None => None,
        }
    } else {
        None
    };

    let mut record = AnalysisRecord {
        analysis_id: store::new_id(),
        flow,
        inputs: inputs.clone(),
        schema: None,
        row_count: None,
        result_ref: None,
        result_hash: None,
        semantic_hash: None,
        evidence_ref: None,
        review_counts: None,
        status,
        error_code: failure.as_ref().map(|failure| failure.code),
        initiated_by: Initiator::Manual,
        retry_of: run.retry_of.clone(),
        run_id: Some(run.id.to_string()),
        started_at: run.started_at.to_string(),
        finished_at: run.finished_at.to_string(),
    };

    if status == AnalysisStatus::Succeeded {
        match semantic_hash(&record.flow, &inputs) {
            Ok(hash) => record.semantic_hash = Some(hash),
            Err(error) => {
                record.status = AnalysisStatus::Failed;
                record.error_code = Some(error.code);
                failure = Some(error);
            }
        }
    }

    let attempt = register(
        project_dir,
        record,
        result_source.as_deref(),
        evidence_source.as_deref(),
    )?;
    // Retention must never fail the run that just registered (ADR-016).
    let _ = prune_analyses(project_dir);
    Ok(AnalysisAttempt {
        message: attempt
            .message
            .or_else(|| failure.map(|failure| failure.message)),
        record: attempt.record,
    })
}

/// Classifies an unclean run; a clean run yields no failure.
fn run_failure(run: &RunContext<'_>) -> Option<AnalysisFailure> {
    if run.timed_out {
        return Some(AnalysisFailure::new(ErrorCode::Timeout, "run timed out"));
    }
    match run.exit_code {
        Some(0) => None,
        Some(code) => Some(AnalysisFailure::new(
            ErrorCode::Internal,
            format!("non-zero exit: {code}"),
        )),
        None => Some(AnalysisFailure::new(
            ErrorCode::Internal,
            "run ended without an exit code",
        )),
    }
}

/// Hashes the flow version: the command plus each declared implementation file.
/// Paths are sorted and deduplicated so declaration order does not matter.
fn script_hash(
    project_dir: &Path,
    command: &str,
    spec: &TaskAnalysisSpec,
) -> Result<String, AnalysisFailure> {
    let mut hasher = Sha256::new();
    hasher.update(command.as_bytes());
    hasher.update([0u8]);
    let mut paths: Vec<&str> = spec
        .implementation_paths
        .iter()
        .map(String::as_str)
        .collect();
    paths.sort_unstable();
    paths.dedup();
    for path in paths {
        let resolved = store::resolve_within(project_dir, path).map_err(|error| {
            AnalysisFailure::new(
                ErrorCode::InvalidRequest,
                format!("implementation path {path}: {error}"),
            )
        })?;
        let bytes = std::fs::read(&resolved).map_err(|error| {
            AnalysisFailure::new(
                ErrorCode::ResourceNotFound,
                format!("implementation file {path}: {error}"),
            )
        })?;
        hasher.update(path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        hasher.update([0u8]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Reads a run-declared manifest of `AnalysisInput` refs from a
/// project_dir-relative path.
fn read_input_manifest(
    project_dir: &Path,
    relative: &str,
) -> Result<Vec<AnalysisInput>, AnalysisFailure> {
    let path = store::resolve_within(project_dir, relative).map_err(|error| {
        AnalysisFailure::new(
            ErrorCode::InvalidRequest,
            format!("inputs manifest {relative}: {error}"),
        )
    })?;
    let bytes = std::fs::read(&path).map_err(|error| {
        AnalysisFailure::new(
            ErrorCode::Internal,
            format!("inputs manifest {relative}: {error}"),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        AnalysisFailure::new(
            ErrorCode::InvalidRequest,
            format!("inputs manifest {relative}: {error}"),
        )
    })
}

fn param_hash(params: &BTreeMap<String, String>) -> String {
    store::sha256_hex(&serde_json::to_vec(params).unwrap_or_default())
}

/// Semantic identity of a result: the flow version (which already covers the
/// command, implementation files and normalized parameters) plus the exact
/// inputs. Inputs carrying a prior result's logical hash therefore propagate
/// upstream content (ADR-016 decision six).
fn semantic_hash(
    flow: &AnalysisFlowRef,
    inputs: &[AnalysisInput],
) -> Result<String, AnalysisFailure> {
    let encoded = serde_json::to_vec(inputs).map_err(|error| {
        AnalysisFailure::new(
            ErrorCode::Internal,
            format!("inputs cannot be encoded: {error}"),
        )
    })?;
    let mut hasher = Sha256::new();
    hasher.update(flow.script_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(flow.param_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(encoded);
    Ok(format!("{:x}", hasher.finalize()))
}
