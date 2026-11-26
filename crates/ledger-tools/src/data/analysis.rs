//! Analysis result records produced by project-defined flows (ADR-016).
//!
//! A run that is part of a task declaring `analysis` writes its result and
//! evidence Parquet to workspace-relative paths. After the run, the control
//! plane ingests those files into `.ledger/analyses/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ledger_core::{
    AnalysisAttempt, AnalysisFlowRef, AnalysisInput, AnalysisRecord, AnalysisStatus,
    ArtifactPreview, ColumnSchema, Initiator, LogicalType, RecordRef, RepeatableTask, ReviewCounts,
    ReviewEntry, ReviewStatus, ScalarValue, TableRef, TaskAnalysisSpec, REVIEW_ROW_ID_COLUMN,
    REVIEW_STATUS_COLUMN,
};
use sha2::{Digest, Sha256};

use crate::error::{ErrorCode, ToolError};
use crate::store;

/// Failure detail of one analysis attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
struct AnalysisFailure {
    code: ErrorCode,
    message: String,
}

impl AnalysisFailure {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub const ANALYSES_DIR: &str = "analyses";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";
pub const EVIDENCE_FILE: &str = "evidence.parquet";
/// Append-only audit log of row-level review actions (ADR-016 decision four).
pub const REVIEWS_FILE: &str = "reviews.jsonl";
/// Reviewer identity recorded in the audit log. Accounts are not modeled yet.
pub const REVIEW_ACTOR: &str = "local";
/// Rows returned by one review preview (ADR-006: bounded reads only).
pub const PREVIEW_ROWS: usize = 200;
/// Rows scanned when filtering a preview by review status.
const PREVIEW_SCAN_ROWS: usize = 2_000;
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
pub fn load(workspace: &Path, analysis_id: &str) -> Result<AnalysisRecord, ToolError> {
    store::validate_id(analysis_id)?;
    let manifest = dir(workspace, analysis_id).join(MANIFEST_FILE);
    store::read_json_required(&manifest)
}

/// Lists analysis records newest first.
pub fn list(workspace: &Path) -> Result<Vec<AnalysisRecord>, ToolError> {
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

/// Persists a built record, copying its result and evidence files into the
/// analysis directory, enforcing the reviewable-result contract and
/// recomputing content hashes.
///
/// Returns the attempt so a caller can surface the human-readable failure
/// detail that the manifest does not store.
fn register(
    workspace: &Path,
    mut record: AnalysisRecord,
    result_source: Option<&Path>,
    evidence_source: Option<&Path>,
) -> Result<AnalysisAttempt, ToolError> {
    store::validate_id(&record.analysis_id)?;
    let target = dir(workspace, &record.analysis_id);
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
                record.error_code = Some(failure.code.as_str().to_string());
                record.result_ref = None;
                record.evidence_ref = None;
                record.review_counts = None;
                record.logical_hash = None;
                message = Some(failure.message);
                for name in [RESULT_FILE, EVIDENCE_FILE] {
                    let _ = std::fs::remove_file(target.join(name));
                }
            }
        }
    }

    if let Some(result_ref) = &record.result_ref {
        let path = target.join(result_ref);
        record.schema = ledger_batch::read_schema(&path).ok();
        record.row_count = ledger_batch::num_rows(&path).ok();
        record.result_hash = Some(store::hash_file(&path)?);
    }

    let manifest = target.join(MANIFEST_FILE);
    store::write_json(&manifest, &record)?;
    Ok(AnalysisAttempt { record, message })
}

/// Enforces the reviewable-result contract on the copied files and appends the
/// reserved status column initialized to `pending`.
fn prepare_reviewable(target: &Path) -> Result<ReviewCounts, AnalysisFailure> {
    let result_path = target.join(RESULT_FILE);
    let (columns, rows) = ledger_batch::read_table(&result_path)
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
        ledger_batch::read_table(&evidence_path).map_err(|error| {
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
fn write_table(
    path: &Path,
    columns: &[ColumnSchema],
    rows: &[ledger_batch::Row],
) -> Result<(), String> {
    let batch = ledger_batch::record_batch(columns, rows).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("parquet.tmp");
    let mut sink = ledger_batch::BatchSink::create(&tmp, columns).map_err(|e| e.to_string())?;
    sink.write(&batch).map_err(|error| error.to_string())?;
    sink.finish().map_err(|error| error.to_string())?;
    std::fs::rename(&tmp, path).map_err(|error| error.to_string())
}

fn row_id_of(row: &[Option<ScalarValue>], index: usize) -> Option<&str> {
    match row.get(index) {
        Some(Some(ScalarValue::String(id))) if !id.is_empty() => Some(id),
        _ => None,
    }
}

/// Minimal facts needed from a completed run to register its analysis result.
pub struct RunContext<'a> {
    pub id: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Previous analysis this run retries, when the caller asked for a retry.
    pub retry_of: Option<RecordRef>,
}

/// Parameter values a run uses: each declared parameter's default.
pub fn params_from_spec(spec: &TaskAnalysisSpec) -> BTreeMap<String, String> {
    spec.params
        .iter()
        .filter_map(|param| {
            param
                .default
                .as_ref()
                .map(|value| (param.name.clone(), value.clone()))
        })
        .collect()
}

/// Validates a task-declared analysis flow before it is saved: every path must
/// stay inside the workspace, and a flow must name a result file.
pub fn validate_spec(workspace: &Path, spec: &TaskAnalysisSpec) -> Result<(), String> {
    if spec.name.trim().is_empty() {
        return Err(String::from("analysis flow name must not be empty"));
    }
    if spec.result_path.trim().is_empty() {
        return Err(String::from("analysis result path must not be empty"));
    }
    for path in std::iter::once(&spec.result_path)
        .chain(spec.evidence_path.iter())
        .chain(spec.inputs_path.iter())
        .chain(spec.implementation_paths.iter())
    {
        store::resolve_within(workspace, path).map_err(|error| error.to_string())?;
    }
    let mut names = HashSet::new();
    for param in &spec.params {
        let name = param.name.trim();
        if name.is_empty() {
            return Err(String::from("parameter names must not be empty"));
        }
        if !names.insert(name) {
            return Err(format!("duplicate parameter `{name}`"));
        }
    }
    Ok(())
}

/// Builds and persists an analysis attempt from a task-declared flow and a
/// completed run (ADR-016 decisions two and three).
pub fn register_from_run(
    workspace: &Path,
    task: &RepeatableTask,
    run: RunContext<'_>,
    params: &BTreeMap<String, String>,
) -> Result<AnalysisAttempt, ToolError> {
    let spec = task
        .analysis
        .as_ref()
        .ok_or_else(|| ToolError::InvalidRequest("task does not declare an analysis".into()))?;

    // The run outcome is checked first: an unclean run leaves no trustworthy
    // outputs to validate.
    let mut failure = run_failure(&run);
    let script_hash = match script_hash(workspace, task, spec) {
        Ok(hash) => hash,
        Err(error) => {
            if failure.is_none() {
                failure = Some(error);
            }
            store::sha256_hex(task.command.as_bytes())
        }
    };
    let flow = AnalysisFlowRef {
        name: spec.name.clone(),
        script_hash,
        param_hash: param_hash(params),
        requires_review: spec.requires_review,
    };

    // A run may declare the inputs it consumed via a workspace-relative JSON
    // manifest. The control plane validates every ref (existence + hash where
    // the variant carries one); any failure voids the result's integrity
    // (ADR-016 stage 3, decision six).
    let inputs = if failure.is_none() {
        match &spec.inputs_path {
            Some(relative) => match read_input_manifest(workspace, relative) {
                Ok(parsed) => match validate_inputs(workspace, &parsed) {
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
        existing_within(workspace, &spec.result_path)?
    } else {
        None
    };
    let evidence_source = if status == AnalysisStatus::Succeeded {
        match &spec.evidence_path {
            Some(relative) => existing_within(workspace, relative)?,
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
        logical_hash: None,
        evidence_ref: None,
        review_counts: None,
        status,
        error_code: failure
            .as_ref()
            .map(|failure| failure.code.as_str().to_string()),
        initiated_by: Initiator::Manual,
        retry_of: run.retry_of.clone(),
        run_id: Some(run.id.to_string()),
        started_at: run.started_at.to_string(),
        finished_at: run.finished_at.to_string(),
    };

    if status == AnalysisStatus::Succeeded {
        match logical_hash(&record.flow, &inputs) {
            Ok(hash) => record.logical_hash = Some(hash),
            Err(error) => {
                record.status = AnalysisStatus::Failed;
                record.error_code = Some(error.code.as_str().to_string());
                failure = Some(error);
            }
        }
    }

    let attempt = register(
        workspace,
        record,
        result_source.as_deref(),
        evidence_source.as_deref(),
    )?;
    // Retention must never fail the run that just registered (ADR-016).
    let _ = prune_analyses(workspace);
    Ok(AnalysisAttempt {
        message: attempt
            .message
            .or_else(|| failure.map(|failure| failure.message)),
        record: attempt.record,
    })
}

/// Removes analysis records beyond the retention bound.
///
/// A record still referenced as an input by another analysis is kept so
/// provenance never dangles. Failures are ignored: retention must not fail a
/// completed run.
pub fn prune_analyses(workspace: &Path) -> Result<(), ToolError> {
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
pub fn referenced_by_analysis(workspace: &Path, table: &TableRef) -> Result<bool, ToolError> {
    for record in list(workspace)? {
        if record.inputs.iter().any(|input| {
            matches!(input, AnalysisInput::Table { table: referenced } if referenced == table)
        }) {
            return Ok(true);
        }
    }
    Ok(false)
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
    workspace: &Path,
    task: &RepeatableTask,
    spec: &TaskAnalysisSpec,
) -> Result<String, AnalysisFailure> {
    let mut hasher = Sha256::new();
    hasher.update(task.command.as_bytes());
    hasher.update([0u8]);
    let mut paths: Vec<&str> = spec
        .implementation_paths
        .iter()
        .map(String::as_str)
        .collect();
    paths.sort_unstable();
    paths.dedup();
    for path in paths {
        let resolved = store::resolve_within(workspace, path).map_err(|error| {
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
/// workspace-relative path.
fn read_input_manifest(
    workspace: &Path,
    relative: &str,
) -> Result<Vec<AnalysisInput>, AnalysisFailure> {
    let path = store::resolve_within(workspace, relative).map_err(|error| {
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

/// Validates that every declared input resolves to the artifact it names.
/// Violations are reported together; the first one's code names the failure.
fn validate_inputs(workspace: &Path, inputs: &[AnalysisInput]) -> Result<(), AnalysisFailure> {
    let mut failures = Vec::new();
    for input in inputs {
        if let Err(failure) = validate_input(workspace, input) {
            failures.push(failure);
        }
    }
    let mut failures = failures.into_iter();
    let first = match failures.next() {
        Some(first) => first,
        None => return Ok(()),
    };
    let mut message = first.message.clone();
    for failure in failures {
        message.push_str("; ");
        message.push_str(&failure.message);
    }
    Err(AnalysisFailure {
        code: first.code,
        message,
    })
}

fn validate_input(workspace: &Path, input: &AnalysisInput) -> Result<(), AnalysisFailure> {
    match input {
        AnalysisInput::Table { table } => validate_table(workspace, table),
        AnalysisInput::AnalysisResult {
            analysis_id,
            logical_hash,
        } => validate_analysis_input(workspace, analysis_id, logical_hash),
    }
}

fn validate_table(workspace: &Path, table: &TableRef) -> Result<(), AnalysisFailure> {
    match table {
        TableRef::WorkspaceFile { path, sha256 } => {
            let resolved = store::resolve_within(workspace, path).map_err(|error| {
                AnalysisFailure::new(
                    ErrorCode::InvalidRequest,
                    format!("workspace file {path}: {error}"),
                )
            })?;
            if !resolved.is_file() {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("workspace file not found: {path}"),
                ));
            }
            let actual = store::hash_file(&resolved).map_err(|error| {
                AnalysisFailure::new(
                    ErrorCode::Internal,
                    format!("workspace file {path}: {error}"),
                )
            })?;
            if actual != *sha256 {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("workspace file hash mismatch: {path}"),
                ));
            }
            Ok(())
        }
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory =
                crate::dataset::extraction_dir(workspace, connection_id, resource, extraction_id)
                    .map_err(|error| {
                    AnalysisFailure::new(ErrorCode::InvalidRequest, error.to_string())
                })?;
            if !directory.join(crate::dataset::MANIFEST_FILE).is_file() {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!(
                        "extraction batch not found: {connection_id}/{resource}/{extraction_id}"
                    ),
                ));
            }
            Ok(())
        }
        TableRef::QueryResult { query_id, sha256 } => {
            let directory = crate::dataset::query_dir(workspace, query_id).map_err(|error| {
                AnalysisFailure::new(ErrorCode::InvalidRequest, error.to_string())
            })?;
            let manifest_path = directory.join(crate::dataset::MANIFEST_FILE);
            if !manifest_path.is_file() {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("query result not found: {query_id}"),
                ));
            }
            let manifest = crate::dataset::read_query_manifest(&directory).map_err(|error| {
                AnalysisFailure::new(
                    ErrorCode::Internal,
                    format!("query result {query_id}: {error}"),
                )
            })?;
            if manifest.result_hash.as_deref() != Some(sha256) {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("query result hash mismatch: {query_id}"),
                ));
            }
            Ok(())
        }
    }
}

/// A prior analysis result must still be the successful record with the
/// semantic hash the consumer fixed (ADR-016 decision six).
fn validate_analysis_input(
    workspace: &Path,
    analysis_id: &str,
    expected: &str,
) -> Result<(), AnalysisFailure> {
    store::validate_id(analysis_id)
        .map_err(|error| AnalysisFailure::new(ErrorCode::InvalidRequest, error.to_string()))?;
    let manifest = dir(workspace, analysis_id).join(MANIFEST_FILE);
    let record: AnalysisRecord = match store::read_json_required(&manifest) {
        Ok(record) => record,
        Err(_) if !manifest.is_file() => {
            return Err(AnalysisFailure::new(
                ErrorCode::ResourceNotFound,
                format!("analysis result not found: {analysis_id}"),
            ))
        }
        Err(error) => {
            return Err(AnalysisFailure::new(
                ErrorCode::Internal,
                format!("analysis result {analysis_id}: {error}"),
            ))
        }
    };
    if record.status != AnalysisStatus::Succeeded {
        return Err(AnalysisFailure::new(
            ErrorCode::InputChanged,
            format!("analysis result {analysis_id} did not succeed"),
        ));
    }
    if record.logical_hash.as_deref() != Some(expected) {
        return Err(AnalysisFailure::new(
            ErrorCode::InputChanged,
            format!("analysis result hash mismatch: {analysis_id}"),
        ));
    }
    Ok(())
}

fn existing_within(workspace: &Path, relative: &str) -> Result<Option<PathBuf>, ToolError> {
    let resolved = store::resolve_within(workspace, relative)?;
    if resolved.is_file() {
        Ok(Some(resolved))
    } else {
        Ok(None)
    }
}

/// Bounded preview of one analysis result, optionally filtered to a single
/// review state. Filtering scans a bounded window and reports truncation
/// instead of materializing the whole result (ADR-006).
pub fn preview(
    workspace: &Path,
    analysis_id: &str,
    status: Option<ReviewStatus>,
    limit: Option<usize>,
) -> Result<ArtifactPreview, ToolError> {
    let record = load(workspace, analysis_id)?;
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        ToolError::InvalidRequest(format!("analysis `{analysis_id}` has no result"))
    })?;
    let path = dir(workspace, analysis_id).join(&result_ref);
    let limit = limit.unwrap_or(PREVIEW_ROWS).clamp(1, PREVIEW_ROWS);
    let scan = if status.is_some() {
        PREVIEW_SCAN_ROWS.max(limit)
    } else {
        limit
    };
    let mut preview =
        crate::preview::read_parquet(&path, format!("analyses/{analysis_id}/{result_ref}"), scan)?;

    if let Some(status) = status {
        // A non-reviewable flow carries no status column; the unfiltered view
        // is then the honest answer.
        if let Some(index) = preview
            .headers
            .iter()
            .position(|header| header == REVIEW_STATUS_COLUMN)
        {
            let label = status.label();
            let mut matched: Vec<Vec<String>> = preview
                .rows
                .into_iter()
                .filter(|row| row.get(index).map(String::as_str) == Some(label))
                .collect();
            let more = matched.len() > limit;
            matched.truncate(limit);
            preview.truncated = preview.truncated || more;
            preview.rows = matched;
        }
    }
    Ok(preview)
}

/// Applies one review action to a set of rows: rewrites the status column,
/// appends audit lines and refreshes counts (ADR-016 decision four).
///
/// Rows keep `pending` until the action succeeds in full; the audit log is
/// append-only and never rewritten.
pub fn set_review_status(
    workspace: &Path,
    analysis_id: &str,
    row_ids: &[String],
    action: ReviewStatus,
    note: Option<&str>,
) -> Result<AnalysisRecord, ToolError> {
    if action == ReviewStatus::Pending {
        return Err(ToolError::InvalidRequest(String::from(
            "pending is not a review action",
        )));
    }
    if row_ids.is_empty() {
        return Err(ToolError::InvalidRequest(String::from(
            "select at least one row",
        )));
    }
    let mut record = load(workspace, analysis_id)?;
    if record.status != AnalysisStatus::Succeeded || !record.flow.requires_review {
        return Err(ToolError::InvalidRequest(format!(
            "analysis `{analysis_id}` has no reviewable result"
        )));
    }
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        ToolError::InvalidRequest(format!("analysis `{analysis_id}` has no result"))
    })?;
    let evidence_ref = record.evidence_ref.clone().ok_or_else(|| {
        ToolError::InvalidRequest(format!("analysis `{analysis_id}` has no evidence"))
    })?;
    let target = dir(workspace, analysis_id);
    if !target.join(&evidence_ref).is_file() {
        return Err(ToolError::InvalidRequest(format!(
            "evidence for analysis `{analysis_id}` is missing"
        )));
    }
    let result_path = target.join(&result_ref);
    let (columns, mut rows) = ledger_batch::read_table(&result_path)?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| ToolError::InvalidRequest(String::from("result has no row ids")))?;
    let status_index = columns
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .ok_or_else(|| ToolError::InvalidRequest(String::from("result has no review status")))?;

    let positions: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(position, row)| row_id_of(row, id_index).map(|id| (id, position)))
        .collect();
    let mut targets: Vec<usize> = Vec::with_capacity(row_ids.len());
    for id in row_ids {
        let position = *positions
            .get(id.as_str())
            .ok_or_else(|| ToolError::InvalidRequest(format!("row not found: {id}")))?;
        if !targets.contains(&position) {
            targets.push(position);
        }
    }

    // Decision six: a row without locatable evidence never leaves `pending`.
    let (evidence_columns, evidence_rows) = ledger_batch::read_table(&target.join(&evidence_ref))?;
    let evidence_index = evidence_columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| ToolError::InvalidRequest(String::from("evidence has no row ids")))?;
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    for position in &targets {
        let id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        if !covered.contains(id) {
            return Err(ToolError::InvalidRequest(format!(
                "no evidence for row {id}"
            )));
        }
    }

    let label = action.label().to_string();
    for position in &targets {
        rows[*position][status_index] = Some(ScalarValue::String(label.clone()));
    }
    write_table(&result_path, &columns, &rows).map_err(ToolError::InvalidRequest)?;

    let reviews_path = target.join(REVIEWS_FILE);
    let at = store::now();
    for position in &targets {
        let row_id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        store::append_jsonl(
            &reviews_path,
            &ReviewEntry {
                result_ref: result_ref.clone(),
                row_id: row_id.to_string(),
                action,
                actor: REVIEW_ACTOR.to_string(),
                at: at.clone(),
                note: note.map(str::to_string),
            },
        )?;
    }

    record.review_counts = Some(count_statuses(&rows, status_index));
    record.row_count = Some(rows.len() as u64);
    record.result_hash = Some(store::hash_file(&result_path)?);
    store::write_json(&target.join(MANIFEST_FILE), &record)?;
    Ok(record)
}

/// Audit log of review actions on one analysis, oldest first.
pub fn review_entries(workspace: &Path, analysis_id: &str) -> Result<Vec<ReviewEntry>, ToolError> {
    store::validate_id(analysis_id)?;
    store::read_jsonl(&dir(workspace, analysis_id).join(REVIEWS_FILE))
}

fn count_statuses(rows: &[ledger_batch::Row], status_index: usize) -> ReviewCounts {
    let mut counts = ReviewCounts::default();
    for row in rows {
        match row.get(status_index).and_then(|cell| cell.as_ref()) {
            Some(ScalarValue::String(label)) if label == ReviewStatus::Accepted.label() => {
                counts.accepted += 1;
            }
            Some(ScalarValue::String(label)) if label == ReviewStatus::Rejected.label() => {
                counts.rejected += 1;
            }
            Some(ScalarValue::String(label)) if label == ReviewStatus::Deferred.label() => {
                counts.deferred += 1;
            }
            _ => counts.pending += 1,
        }
    }
    counts
}

fn param_hash(params: &BTreeMap<String, String>) -> String {
    store::sha256_hex(&serde_json::to_vec(params).unwrap_or_default())
}

/// Semantic identity of a result: the flow version (which already covers the
/// command, implementation files and normalized parameters) plus the exact
/// inputs. Inputs carrying a prior result's logical hash therefore propagate
/// upstream content (ADR-016 decision six).
fn logical_hash(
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

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::{
        ColumnSchema, LogicalType, RecordKind, ScalarValue, TaskAnalysisSpec, TaskParameter,
    };
    use std::fs;

    fn task_with_analysis(requires_review: bool) -> RepeatableTask {
        RepeatableTask {
            id: String::from("task-1"),
            name: String::from("phone-dedupe"),
            command: String::from("python3 dedupe.py"),
            network: ledger_core::NetworkPolicy::Disabled,
            origin_run_id: String::from("origin-run"),
            created_at: String::from("2026-01-01T00:00:00Z"),
            analysis: Some(TaskAnalysisSpec {
                name: String::from("phone-dedupe"),
                requires_review,
                result_path: String::from("outputs/result.parquet"),
                evidence_path: Some(String::from("outputs/evidence.parquet")),
                inputs_path: None,
                implementation_paths: Vec::new(),
                params: Vec::new(),
            }),
        }
    }

    fn write_parquet(path: &Path) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        let columns = vec![ColumnSchema {
            name: String::from("email"),
            logical_type: LogicalType::String,
            nullable: false,
        }];
        let rows = vec![
            vec![Some(ScalarValue::String(String::from("a@x.com")))],
            vec![Some(ScalarValue::String(String::from("b@x.com")))],
        ];
        let batch = ledger_batch::record_batch(&columns, &rows).expect("batch");
        let mut sink = ledger_batch::BatchSink::create(path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");
    }

    fn text(value: &str) -> Option<ScalarValue> {
        Some(ScalarValue::String(value.to_string()))
    }

    fn text_column(name: &str) -> ColumnSchema {
        ColumnSchema {
            name: name.to_string(),
            logical_type: LogicalType::String,
            nullable: false,
        }
    }

    fn write_table_file(path: &Path, columns: &[ColumnSchema], rows: &[Vec<Option<ScalarValue>>]) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        let batch = ledger_batch::record_batch(columns, rows).expect("batch");
        let mut sink = ledger_batch::BatchSink::create(path, columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");
    }

    /// A reviewable candidate-pair result: stable row ids plus the pair.
    fn write_reviewable_result(path: &Path) {
        let columns = vec![text_column(REVIEW_ROW_ID_COLUMN), text_column("email")];
        let rows = vec![
            vec![text("r1"), text("a@x.com")],
            vec![text("r2"), text("a@x.com")],
        ];
        write_table_file(path, &columns, &rows);
    }

    fn write_evidence(path: &Path, ids: &[&str]) {
        let columns = vec![text_column(REVIEW_ROW_ID_COLUMN), text_column("reason")];
        let rows: Vec<Vec<Option<ScalarValue>>> = ids
            .iter()
            .map(|id| vec![text(id), text("domain match")])
            .collect();
        write_table_file(path, &columns, &rows);
    }

    fn prepare_worker() {
        if std::env::var_os("LEDGER_QUERY_BIN").is_some() {
            return;
        }
        let name = format!("ledger-query-worker{}", std::env::consts::EXE_SUFFIX);
        let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(name);
        assert!(
            candidate.is_file(),
            "build ledger-query-worker or set LEDGER_QUERY_BIN before running analysis preview tests"
        );
        std::env::set_var("LEDGER_QUERY_BIN", candidate);
    }

    fn register_reviewable(workspace: &Path) -> AnalysisRecord {
        write_reviewable_result(&workspace.join("outputs/result.parquet"));
        write_evidence(&workspace.join("outputs/evidence.parquet"), &["r1", "r2"]);
        register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register reviewable")
        .record
    }

    fn run_context(exit_code: Option<i32>) -> RunContext<'static> {
        RunContext {
            id: "run-1",
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
            exit_code,
            timed_out: false,
            retry_of: None,
        }
    }

    fn task_with_inputs(inputs_path: &str) -> RepeatableTask {
        let mut task = task_with_analysis(false);
        task.analysis.as_mut().expect("analysis").inputs_path = Some(inputs_path.to_string());
        task
    }

    fn write_inputs_manifest(path: &Path, inputs: &[AnalysisInput]) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        let json = serde_json::to_vec(inputs).expect("serialize inputs");
        fs::write(path, json).expect("write inputs manifest");
    }

    #[test]
    fn registers_reviewable_result_with_pending_counts() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        let record = register_reviewable(workspace);

        assert_eq!(record.status, AnalysisStatus::Succeeded);
        assert_eq!(record.row_count, Some(2));
        assert_eq!(record.result_ref.as_deref(), Some(RESULT_FILE));
        assert_eq!(record.evidence_ref.as_deref(), Some(EVIDENCE_FILE));
        assert!(record.result_hash.is_some());
        assert!(record.logical_hash.is_some());
        assert_eq!(record.flow.script_hash.len(), 64);
        let counts = record.review_counts.expect("review counts");
        assert_eq!(counts.pending, 2);
        assert_eq!(counts.accepted + counts.rejected + counts.deferred, 0);

        // The status column is appended and initialized to pending.
        let schema =
            ledger_batch::read_schema(&dir(workspace, &record.analysis_id).join(RESULT_FILE))
                .expect("schema");
        assert!(schema
            .iter()
            .any(|column| column.name == REVIEW_STATUS_COLUMN));
        let (_, rows) =
            ledger_batch::read_table(&dir(workspace, &record.analysis_id).join(RESULT_FILE))
                .expect("rows");
        let status_index = schema
            .iter()
            .position(|column| column.name == REVIEW_STATUS_COLUMN)
            .expect("status column");
        assert!(rows.iter().all(|row| matches!(
            row[status_index].as_ref(),
            Some(ScalarValue::String(label)) if label == ReviewStatus::Pending.label()
        )));

        let listed = list(workspace).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].analysis_id, record.analysis_id);
        let loaded = load(workspace, &record.analysis_id).expect("load");
        assert_eq!(loaded.result_ref, record.result_ref);

        // Artifacts are copied into the ledger-owned analysis directory.
        assert!(dir(workspace, &record.analysis_id)
            .join(RESULT_FILE)
            .is_file());
    }

    #[test]
    fn reviewable_result_requires_row_ids() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        // Same candidate rows, but no stable id column.
        write_parquet(&workspace.join("outputs/result.parquet"));
        write_evidence(&workspace.join("outputs/evidence.parquet"), &["r1", "r2"]);

        let record = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("INVALID_REQUEST"));
        assert!(record.result_ref.is_none());
        assert!(record.review_counts.is_none());
    }

    #[test]
    fn reviewable_result_requires_evidence_file() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_reviewable_result(&workspace.join("outputs/result.parquet"));

        let record = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("RESOURCE_NOT_FOUND"));
        assert!(record.result_ref.is_none());
    }

    #[test]
    fn reviewable_result_requires_evidence_for_every_row() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_reviewable_result(&workspace.join("outputs/result.parquet"));
        write_evidence(&workspace.join("outputs/evidence.parquet"), &["r1"]);

        let record = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("RESOURCE_NOT_FOUND"));
    }

    #[test]
    fn review_actions_update_status_counts_and_audit() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        let record = register_reviewable(workspace);

        let updated = set_review_status(
            workspace,
            &record.analysis_id,
            &[String::from("r1")],
            ReviewStatus::Accepted,
            Some("同一邮箱重复"),
        )
        .expect("accept");
        let counts = updated.review_counts.expect("counts");
        assert_eq!(counts.accepted, 1);
        assert_eq!(counts.pending, 1);

        let deferred = set_review_status(
            workspace,
            &record.analysis_id,
            &[String::from("r2")],
            ReviewStatus::Deferred,
            None,
        )
        .expect("defer");
        let counts = deferred.review_counts.expect("counts");
        assert_eq!(counts.accepted, 1);
        assert_eq!(counts.deferred, 1);
        assert_eq!(counts.pending, 0);

        // Audit lines are appended in order and are never rewritten.
        let entries = review_entries(workspace, &record.analysis_id).expect("entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].row_id, "r1");
        assert_eq!(entries[0].action, ReviewStatus::Accepted);
        assert_eq!(entries[0].actor, REVIEW_ACTOR);
        assert_eq!(entries[0].result_ref, RESULT_FILE);
        assert_eq!(entries[0].note.as_deref(), Some("同一邮箱重复"));
        assert_eq!(entries[1].row_id, "r2");
        assert_eq!(entries[1].action, ReviewStatus::Deferred);

        // The manifest reflects the new counts, and the status column agrees.
        let reloaded = load(workspace, &record.analysis_id).expect("reload");
        assert_eq!(reloaded.review_counts.expect("counts").accepted, 1);

        prepare_worker();
        let preview = preview(
            workspace,
            &record.analysis_id,
            Some(ReviewStatus::Accepted),
            None,
        )
        .expect("preview");
        assert_eq!(preview.rows.len(), 1);
        assert_eq!(preview.rows[0][0], "r1");
    }

    #[test]
    fn review_rejects_pending_and_unknown_rows() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        let record = register_reviewable(workspace);

        assert!(set_review_status(
            workspace,
            &record.analysis_id,
            &[String::from("r1")],
            ReviewStatus::Pending,
            None,
        )
        .is_err());
        assert!(set_review_status(
            workspace,
            &record.analysis_id,
            &[String::from("missing")],
            ReviewStatus::Rejected,
            None,
        )
        .is_err());
        assert!(set_review_status(
            workspace,
            &record.analysis_id,
            &[],
            ReviewStatus::Rejected,
            None,
        )
        .is_err());
        // Failed actions leave the record untouched.
        let counts = load(workspace, &record.analysis_id)
            .expect("reload")
            .review_counts
            .expect("counts");
        assert_eq!(counts.pending, 2);
        assert!(review_entries(workspace, &record.analysis_id)
            .expect("entries")
            .is_empty());
    }

    #[test]
    fn non_reviewable_results_reject_review_actions() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));
        let record = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert!(record.review_counts.is_none());
        assert!(set_review_status(
            workspace,
            &record.analysis_id,
            &[String::from("r1")],
            ReviewStatus::Accepted,
            None,
        )
        .is_err());
    }

    #[test]
    fn non_reviewable_flow_has_no_review_counts() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        let record = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert!(record.review_counts.is_none());
        assert_eq!(record.row_count, Some(2));
    }

    #[test]
    fn failed_run_records_without_result() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();

        let attempt = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(1)),
            &BTreeMap::new(),
        )
        .expect("register failed run");

        let record = attempt.record;
        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("INTERNAL"));
        assert!(record.result_ref.is_none());
        assert!(record.logical_hash.is_none());
        assert!(record.review_counts.is_none());
        assert!(attempt
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("non-zero exit"));
    }

    #[test]
    fn tasks_without_analysis_cannot_register() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut task = task_with_analysis(true);
        task.analysis = None;
        assert!(
            register_from_run(root.path(), &task, run_context(Some(0)), &BTreeMap::new()).is_err()
        );
    }

    #[test]
    fn different_params_change_param_hash_and_logical_hash() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        let mut params_a = BTreeMap::new();
        params_a.insert("threshold".to_string(), "0.8".to_string());
        let mut params_b = BTreeMap::new();
        params_b.insert("threshold".to_string(), "0.9".to_string());

        let a = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &params_a,
        )
        .expect("a")
        .record;
        let b = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &params_b,
        )
        .expect("b")
        .record;

        assert_ne!(a.flow.param_hash, b.flow.param_hash);
        assert_ne!(a.logical_hash, b.logical_hash);
    }

    #[test]
    fn registers_and_validates_workspace_file_input() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        // A deterministic normalization flow: a raw contacts parquet is the
        // input; the run writes a normalized result plus an inputs manifest.
        write_parquet(&workspace.join("inputs/contacts.parquet"));
        write_parquet(&workspace.join("outputs/result.parquet"));
        let input_hash =
            store::hash_file(&workspace.join("inputs/contacts.parquet")).expect("hash");
        let input = AnalysisInput::Table {
            table: TableRef::WorkspaceFile {
                path: String::from("inputs/contacts.parquet"),
                sha256: input_hash,
            },
        };
        write_inputs_manifest(
            &workspace.join("outputs/inputs.json"),
            std::slice::from_ref(&input),
        );

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Succeeded);
        assert_eq!(record.inputs, vec![input]);
        assert!(record.logical_hash.is_some());
        // Same flow/params without declared inputs yields a different logical hash.
        let without = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register without inputs")
        .record;
        assert_ne!(record.logical_hash, without.logical_hash);
    }

    #[test]
    fn different_inputs_change_logical_hash() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        let make_input = |file: &str, content: &[u8]| {
            let path = workspace.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            let sha256 = store::hash_file(&path).unwrap();
            AnalysisInput::Table {
                table: TableRef::WorkspaceFile {
                    path: file.to_string(),
                    sha256,
                },
            }
        };
        let input_a = make_input("inputs/a.bin", b"alpha");
        let input_b = make_input("inputs/b.bin", b"beta");
        write_inputs_manifest(&workspace.join("outputs/inputs-a.json"), &[input_a]);
        write_inputs_manifest(&workspace.join("outputs/inputs-b.json"), &[input_b]);

        let a = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-a.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("a")
        .record;
        let b = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-b.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("b")
        .record;
        assert_ne!(a.logical_hash, b.logical_hash);
    }

    #[test]
    fn tampered_input_hash_marks_record_failed() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("inputs/contacts.parquet"));
        write_parquet(&workspace.join("outputs/result.parquet"));
        let input = AnalysisInput::Table {
            table: TableRef::WorkspaceFile {
                path: String::from("inputs/contacts.parquet"),
                sha256: "0".repeat(64),
            },
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[input]);

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("INPUT_CHANGED"));
        assert!(record.inputs.is_empty());
        assert!(record.logical_hash.is_none());
        assert!(record.review_counts.is_none());
    }

    #[test]
    fn missing_input_manifest_marks_record_failed() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("INTERNAL"));
        assert!(record.inputs.is_empty());
    }

    #[test]
    fn missing_referenced_workspace_file_marks_failed() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));
        let input = AnalysisInput::Table {
            table: TableRef::WorkspaceFile {
                path: String::from("inputs/missing.parquet"),
                sha256: "0".repeat(64),
            },
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[input]);

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register")
        .record;

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("RESOURCE_NOT_FOUND"));
    }

    #[test]
    fn validates_analysis_result_input() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        // The first analysis becomes an input of a second one.
        let first = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("first")
        .record;
        let valid = AnalysisInput::AnalysisResult {
            analysis_id: first.analysis_id.clone(),
            logical_hash: first.logical_hash.clone().expect("logical hash"),
        };
        write_inputs_manifest(
            &workspace.join("outputs/inputs.json"),
            std::slice::from_ref(&valid),
        );
        let second = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("second")
        .record;
        assert_eq!(second.status, AnalysisStatus::Succeeded);
        assert_eq!(second.inputs, vec![valid]);

        // Referencing a nonexistent analysis fails validation.
        let bogus = AnalysisInput::AnalysisResult {
            analysis_id: String::from("does-not-exist"),
            logical_hash: "0".repeat(64),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs-bogus.json"), &[bogus]);
        let third = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-bogus.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("third")
        .record;
        assert_eq!(third.status, AnalysisStatus::Failed);
        assert_eq!(third.error_code.as_deref(), Some("RESOURCE_NOT_FOUND"));

        // A prior result whose semantic hash no longer matches is a changed input.
        let stale = AnalysisInput::AnalysisResult {
            analysis_id: first.analysis_id.clone(),
            logical_hash: "0".repeat(64),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs-stale.json"), &[stale]);
        let fourth = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-stale.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("fourth")
        .record;
        assert_eq!(fourth.status, AnalysisStatus::Failed);
        assert_eq!(fourth.error_code.as_deref(), Some("INPUT_CHANGED"));
    }

    #[test]
    fn implementation_files_participate_in_the_script_hash() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));
        fs::create_dir_all(workspace.join("scripts")).expect("dirs");
        fs::write(workspace.join("scripts/dedupe.py"), b"print('a')").expect("script");

        let task = || {
            let mut task = task_with_analysis(false);
            task.analysis
                .as_mut()
                .expect("analysis")
                .implementation_paths = vec![String::from("scripts/dedupe.py")];
            task
        };

        let before = register_from_run(workspace, &task(), run_context(Some(0)), &BTreeMap::new())
            .expect("before")
            .record;

        fs::write(workspace.join("scripts/dedupe.py"), b"print('b')").expect("script");
        let after = register_from_run(workspace, &task(), run_context(Some(0)), &BTreeMap::new())
            .expect("after")
            .record;

        assert_ne!(before.flow.script_hash, after.flow.script_hash);
        assert_ne!(before.logical_hash, after.logical_hash);

        // A declared implementation file that is missing fails the record.
        fs::remove_file(workspace.join("scripts/dedupe.py")).expect("remove");
        let missing = register_from_run(workspace, &task(), run_context(Some(0)), &BTreeMap::new())
            .expect("missing")
            .record;
        assert_eq!(missing.status, AnalysisStatus::Failed);
        assert_eq!(missing.error_code.as_deref(), Some("RESOURCE_NOT_FOUND"));
    }

    #[test]
    fn retry_records_point_at_the_previous_analysis() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));

        let first = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("first")
        .record;

        let expected = RecordRef {
            kind: RecordKind::Analysis,
            id: first.analysis_id.clone(),
        };
        let mut retry_run = run_context(Some(0));
        retry_run.id = "run-2";
        retry_run.retry_of = Some(expected.clone());
        let retry = register_from_run(
            workspace,
            &task_with_analysis(false),
            retry_run,
            &BTreeMap::new(),
        )
        .expect("retry")
        .record;

        assert_eq!(retry.retry_of, Some(expected));
        assert_eq!(retry.inputs, Vec::new());
    }

    #[test]
    fn declared_parameter_defaults_become_run_params() {
        let spec = TaskAnalysisSpec {
            name: String::from("flow"),
            requires_review: false,
            result_path: String::from("outputs/result.parquet"),
            evidence_path: None,
            inputs_path: None,
            implementation_paths: Vec::new(),
            params: vec![
                TaskParameter {
                    name: String::from("threshold"),
                    description: None,
                    default: Some(String::from("0.8")),
                },
                TaskParameter {
                    name: String::from("label"),
                    description: None,
                    default: None,
                },
            ],
        };

        let params = params_from_spec(&spec);
        assert_eq!(params.get("threshold").map(String::as_str), Some("0.8"));
        assert!(!params.contains_key("label"));
    }

    #[test]
    fn validate_spec_rejects_escaping_paths_and_duplicate_params() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        let valid = task_with_analysis(false).analysis.expect("analysis");
        assert!(validate_spec(workspace, &valid).is_ok());

        let mut absolute = valid.clone();
        absolute.result_path = String::from("/tmp/result.parquet");
        assert!(validate_spec(workspace, &absolute).is_err());

        let mut duplicate = valid.clone();
        duplicate.params = vec![
            TaskParameter {
                name: String::from("x"),
                description: None,
                default: None,
            },
            TaskParameter {
                name: String::from("x"),
                description: None,
                default: None,
            },
        ];
        assert!(validate_spec(workspace, &duplicate).is_err());
    }

    fn stored_record(id: &str, started_at: &str, inputs: Vec<AnalysisInput>) -> AnalysisRecord {
        AnalysisRecord {
            analysis_id: id.to_string(),
            flow: AnalysisFlowRef {
                name: String::from("flow"),
                script_hash: String::from("s"),
                param_hash: String::from("p"),
                requires_review: false,
            },
            inputs,
            schema: None,
            row_count: None,
            result_ref: None,
            result_hash: None,
            logical_hash: None,
            evidence_ref: None,
            review_counts: None,
            status: AnalysisStatus::Failed,
            error_code: Some(String::from("INTERNAL")),
            initiated_by: Initiator::Manual,
            retry_of: None,
            run_id: None,
            started_at: started_at.to_string(),
            finished_at: started_at.to_string(),
        }
    }

    #[test]
    fn retention_keeps_analyses_still_referenced_as_inputs() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        for index in 0..(RETAINED_ANALYSES_PER_PROJECT + 2) {
            let id = format!("a{index:02}");
            let target = dir(workspace, &id);
            fs::create_dir_all(&target).expect("dir");
            store::write_json(
                &target.join(MANIFEST_FILE),
                &stored_record(&id, &format!("2026-01-01T00:{index:02}:00Z"), Vec::new()),
            )
            .expect("write");
        }

        // The oldest record is an input of the newest one and must survive.
        let oldest = String::from("a00");
        let newest = format!("a{:02}", RETAINED_ANALYSES_PER_PROJECT + 1);
        let target = dir(workspace, &newest);
        store::write_json(
            &target.join(MANIFEST_FILE),
            &stored_record(
                &newest,
                "2026-01-02T00:00:00Z",
                vec![AnalysisInput::AnalysisResult {
                    analysis_id: oldest.clone(),
                    logical_hash: String::from("h"),
                }],
            ),
        )
        .expect("write");

        prune_analyses(workspace).expect("prune");

        assert!(dir(workspace, &oldest).join(MANIFEST_FILE).is_file());
        assert!(!dir(workspace, "a01").join(MANIFEST_FILE).is_file());
    }
}
