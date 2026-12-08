//! Registration and ingestion of transform results.

use std::collections::HashSet;
use std::path::Path;

use ledger_types::{
    cell_text, ColumnSchema, Determination, Initiator, LogicalType, RecordRef, ReviewCounts,
    ScalarValue, TransformAttempt, TransformInput, TransformKind, TransformRecord, TransformStatus,
    DETERMINATION_COLUMN, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};
use sha2::{Digest, Sha256};

use super::validate::validate_inputs;
use super::{dir, prune_transforms, TransformFailure, EVIDENCE_FILE};
use crate::error::{ErrorCode, WorkspaceError};
use crate::store;

const RESULT_FILE: &str = "result.parquet";

/// Persists a built record, copying its result and evidence files into the
/// transform directory, enforcing the reviewable-result contract and
/// recomputing content hashes.
///
/// Returns the attempt so a caller can surface the human-readable failure
/// detail that the manifest does not store.
fn register(
    project_dir: &Path,
    mut record: TransformRecord,
    result_source: Option<&Path>,
    evidence_source: Option<&Path>,
) -> Result<TransformAttempt, WorkspaceError> {
    store::validate_id(&record.transform_id)?;
    let target = dir(project_dir, &record.transform_id);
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
    if record.status == TransformStatus::Succeeded && record.requires_review {
        match prepare_reviewable(&target, &record.reviewable_columns) {
            Ok(counts) => record.review_counts = Some(counts),
            Err(failure) => {
                record.status = TransformStatus::Failed;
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
        record.bytes = std::fs::metadata(&path).ok().map(|m| m.len());
        record.result_hash = Some(store::hash_file(&path)?);
    }

    // ADR-029: no more manifest.json — the record lives in ledger.db.
    // The parquet shards still live under `.ledger/transforms/<id>/`.
    mirror_to_db(project_dir, &record, &target)?;
    Ok(TransformAttempt { record, message })
}

/// ADR-029: mirrors the transform record into ledger.db. Source of truth.
/// Failure here is fatal — the registration does not commit without it.
fn mirror_to_db(
    project_dir: &Path,
    record: &TransformRecord,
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
            if let Some(rel) = &record.evidence_ref {
                let path = target.join(rel);
                if let Ok(bytes) = std::fs::read(&path) {
                    let hash = store::sha256_hex(&bytes);
                    let row_count = ledger_parquet_io::num_rows(&path).ok().map(|n| n as i64);
                    store
                        .touch_index(&hash, bytes.len() as i64, row_count)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(format!("touch evidence: {e}")))?;
                }
            }
            let row = ledger_db::TransformRunRow {
                transform_id: record.transform_id.clone(),
                kind: record.kind.as_str().to_string(),
                node_id: record.node_id.clone(),
                parent_run_id: record.parent_run_id.clone(),
                name: record.name.clone(),
                implementation: record.implementation.clone(),
                script_hash: record.script_hash.clone(),
                inputs: serde_json::to_value(&record.inputs)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                requires_review: record.requires_review,
                reviewable_columns: serde_json::to_value(&record.reviewable_columns)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                status: record.status.as_str().to_string(),
                error_code: record.error_code.map(|c| c.as_str().to_string()),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                retry_of: record
                    .retry_of
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                schema: record
                    .schema
                    .as_ref()
                    .and_then(|s| serde_json::to_value(s).ok()),
                row_count: record.row_count.map(|n| n as i64),
                bytes: record.bytes.map(|n| n as i64),
                result_ref: record.result_ref.clone(),
                result_hash: record.result_hash.clone(),
                semantic_hash: record.semantic_hash.clone(),
                evidence_ref: record.evidence_ref.clone(),
                review_counts: record
                    .review_counts
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                max_rows: record.max_rows.map(|n| n as i64),
                started_at: record.started_at.clone(),
                finished_at: record.finished_at.clone(),
            };
            ledger_db::insert_transform_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

fn validate_reviewable_columns(
    columns: &[ColumnSchema],
    reviewable_columns: &[String],
) -> Result<(), TransformFailure> {
    let mut declared = HashSet::new();
    for name in reviewable_columns {
        if name.is_empty() {
            return Err(TransformFailure::new(
                ErrorCode::InvalidRequest,
                "reviewable column names must not be empty",
            ));
        }
        if matches!(
            name.as_str(),
            REVIEW_ROW_ID_COLUMN | REVIEW_STATUS_COLUMN | DETERMINATION_COLUMN
        ) {
            return Err(TransformFailure::new(
                ErrorCode::InvalidRequest,
                format!("reserved column `{name}` cannot be reviewable"),
            ));
        }
        if !declared.insert(name) {
            return Err(TransformFailure::new(
                ErrorCode::InvalidRequest,
                format!("duplicate reviewable column `{name}`"),
            ));
        }
        if !columns.iter().any(|column| &column.name == name) {
            return Err(TransformFailure::new(
                ErrorCode::InvalidRequest,
                format!("reviewable column `{name}` does not exist in the result"),
            ));
        }
    }
    Ok(())
}

/// Enforces the reviewable-result contract on the copied files.
///
/// A transform produced by the DAG executor may omit the reserved row-id
/// column; the host then derives a deterministic id from the row content
/// (ADR-038 decision four), and the same ids are attached to the evidence
/// table when it omits them and has one row per result row. The status column
/// is appended (or reset) to `pending` before any row may leave that state.
fn prepare_reviewable(
    target: &Path,
    reviewable_columns: &[String],
) -> Result<ReviewCounts, TransformFailure> {
    let result_path = target.join(RESULT_FILE);
    let (mut columns, mut rows) = ledger_parquet_io::read_table(&result_path)
        .map_err(|error| TransformFailure::new(ErrorCode::InvalidRequest, error.to_string()))?;
    validate_reviewable_columns(&columns, reviewable_columns)?;

    let id_index = match columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
    {
        Some(index) => index,
        None => {
            let mut seen: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let derived: Vec<String> = rows
                .iter()
                .map(|row| {
                    let base = derived_row_id(&columns, row);
                    let count = seen.entry(base.clone()).or_insert(0);
                    *count += 1;
                    if *count == 1 {
                        base
                    } else {
                        format!("{base}-{count}")
                    }
                })
                .collect();
            columns.push(ColumnSchema {
                name: REVIEW_ROW_ID_COLUMN.to_string(),
                logical_type: LogicalType::String,
                nullable: false,
            });
            for (row, id) in rows.iter_mut().zip(derived) {
                row.push(Some(ScalarValue::String(id)));
            }
            columns.len() - 1
        }
    };

    let mut ids: HashSet<String> = HashSet::new();
    for (offset, row) in rows.iter().enumerate() {
        let id = row_id_of(row, id_index).ok_or_else(|| {
            TransformFailure::new(
                ErrorCode::InvalidRequest,
                format!("row {} has no {REVIEW_ROW_ID_COLUMN}", offset + 1),
            )
        })?;
        if !ids.insert(id.to_string()) {
            return Err(TransformFailure::new(
                ErrorCode::DuplicateKey,
                format!("duplicate {REVIEW_ROW_ID_COLUMN}: {id}"),
            ));
        }
    }

    let evidence_path = target.join(EVIDENCE_FILE);
    if !evidence_path.is_file() {
        return Err(TransformFailure::new(
            ErrorCode::ResourceNotFound,
            "reviewable result requires an evidence file",
        ));
    }
    let (mut evidence_columns, mut evidence_rows) = ledger_parquet_io::read_table(&evidence_path)
        .map_err(|error| {
        TransformFailure::new(ErrorCode::InvalidRequest, format!("evidence: {error}"))
    })?;
    let evidence_index = match evidence_columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
    {
        Some(index) => index,
        None => {
            // Evidence keyed by position: accept it when it has exactly one
            // row per result row and attach the result's derived ids.
            if evidence_rows.len() != rows.len() {
                return Err(TransformFailure::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "evidence is missing the {REVIEW_ROW_ID_COLUMN} column and has {} rows for {} result rows",
                        evidence_rows.len(),
                        rows.len()
                    ),
                ));
            }
            let ids: Vec<String> = rows
                .iter()
                .filter_map(|row| row_id_of(row, id_index).map(str::to_string))
                .collect();
            evidence_columns.push(ColumnSchema {
                name: REVIEW_ROW_ID_COLUMN.to_string(),
                logical_type: LogicalType::String,
                nullable: false,
            });
            for (row, id) in evidence_rows.iter_mut().zip(ids) {
                row.push(Some(ScalarValue::String(id)));
            }
            write_table(&evidence_path, &evidence_columns, &evidence_rows)
                .map_err(|error| TransformFailure::new(ErrorCode::Internal, error))?;
            evidence_columns.len() - 1
        }
    };
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    for id in &ids {
        if !covered.contains(id.as_str()) {
            return Err(TransformFailure::new(
                ErrorCode::ResourceNotFound,
                format!("no evidence row for {id}"),
            ));
        }
    }

    // Write _review_status initial marker (always "pending").
    let status_index = match columns
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
    {
        Some(index) => index,
        None => {
            columns.push(ColumnSchema {
                name: REVIEW_STATUS_COLUMN.to_string(),
                logical_type: LogicalType::String,
                nullable: false,
            });
            let index = columns.len() - 1;
            for row in &mut rows {
                row.push(None);
            }
            index
        }
    };
    for row in &mut rows {
        row[status_index] = Some(ScalarValue::String(String::from("pending")));
    }

    // Write _determination column if not already present (ADR-040 decision two).
    let determination_index = match columns
        .iter()
        .position(|column| column.name == DETERMINATION_COLUMN)
    {
        Some(index) => index,
        None => {
            columns.push(ColumnSchema {
                name: DETERMINATION_COLUMN.to_string(),
                logical_type: LogicalType::String,
                nullable: false,
            });
            let index = columns.len() - 1;
            for row in &mut rows {
                row.push(Some(ScalarValue::String(
                    Determination::Determined.label().to_string(),
                )));
            }
            index
        }
    };
    let _ = determination_index;

    write_table(&result_path, &columns, &rows)
        .map_err(|error| TransformFailure::new(ErrorCode::Internal, error))?;

    // Count initial states: determined rows are review_pending, undetermined
    // rows are resolution_pending.
    let mut counts = ReviewCounts::default();
    for row in &rows {
        let determination = row
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        match determination {
            Determination::Determined => counts.review_pending += 1,
            Determination::Undetermined => counts.resolution_pending += 1,
        }
    }
    Ok(counts)
}

/// Deterministic row identity derived from the row's content: column names
/// plus cell text, excluding the reserved review columns.
fn derived_row_id(columns: &[ColumnSchema], row: &[Option<ScalarValue>]) -> String {
    let mut hasher = Sha256::new();
    for (index, column) in columns.iter().enumerate() {
        if column.name == REVIEW_ROW_ID_COLUMN
            || column.name == REVIEW_STATUS_COLUMN
            || column.name == DETERMINATION_COLUMN
        {
            continue;
        }
        hasher.update(column.name.as_bytes());
        hasher.update([0u8]);
        hasher.update(cell_text(row.get(index).unwrap_or(&None)).as_bytes());
        hasher.update([0u8]);
    }
    format!("{:x}", hasher.finalize())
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

/// Facts the DAG executor hands to [`register_transform`] after a transform
/// node has produced its output on the host.
pub struct RegisterTransform<'a> {
    /// The DAG node id; also the record's display name.
    pub node_id: &'a str,
    /// The task run that produced the output.
    pub task_run_id: &'a str,
    /// Host path of the produced result parquet.
    pub result_path: &'a Path,
    /// Optional host path of the per-row evidence parquet.
    pub evidence_path: Option<&'a Path>,
    /// The transform's implementation source (SQL or Python).
    pub implementation: &'a str,
    /// Content-fixed inputs the transform consumed.
    pub inputs: Vec<TransformInput>,
    pub requires_review: bool,
    pub reviewable_columns: Vec<String>,
    pub retry_of: Option<RecordRef>,
    pub started_at: &'a str,
    pub finished_at: &'a str,
}

/// Registers one transform product as a first-class dataset (ADR-038).
///
/// The record is the authority the catalog resolves a
/// [`ledger_types::DatasetRef::TransformResult`] against: it carries the
/// semantic identity (implementation + inputs), the result hash, and — when
/// `requires_review` — the reviewable rows plus their evidence.
pub fn register_transform(
    project_dir: &Path,
    params: RegisterTransform<'_>,
) -> Result<TransformAttempt, WorkspaceError> {
    let script_hash = store::sha256_hex(params.implementation.as_bytes());

    // A missing output is a failed transform, never a succeeded record with no
    // result. Inputs are content-fixed at registration: a ref that no longer
    // resolves voids the result's integrity (ADR-016 decision six).
    let mut failure = if params.result_path.is_file() {
        None
    } else {
        Some(TransformFailure::new(
            ErrorCode::ResourceNotFound,
            "transform produced no result file",
        ))
    };
    if failure.is_none() {
        failure = validate_inputs(project_dir, &params.inputs).err();
    }
    let inputs = if failure.is_none() {
        params.inputs.clone()
    } else {
        Vec::new()
    };

    let status = if failure.is_none() {
        TransformStatus::Succeeded
    } else {
        TransformStatus::Failed
    };
    let result_source = (status == TransformStatus::Succeeded).then_some(params.result_path);
    let evidence_source = if status == TransformStatus::Succeeded {
        params.evidence_path.filter(|path| path.is_file())
    } else {
        None
    };

    let mut record = TransformRecord {
        transform_id: store::new_id(),
        kind: TransformKind::Declared,
        node_id: Some(params.node_id.to_string()),
        parent_run_id: Some(params.task_run_id.to_string()),
        name: params.node_id.to_string(),
        implementation: params.implementation.to_string(),
        script_hash,
        requires_review: params.requires_review,
        reviewable_columns: params.reviewable_columns,
        inputs: inputs.clone(),
        schema: None,
        row_count: None,
        bytes: None,
        result_ref: None,
        result_hash: None,
        semantic_hash: None,
        evidence_ref: None,
        review_counts: None,
        status,
        error_code: failure.as_ref().map(|failure| failure.code),
        initiated_by: Initiator::Manual,
        retry_of: params.retry_of,
        max_rows: None,
        started_at: params.started_at.to_string(),
        finished_at: params.finished_at.to_string(),
    };

    if status == TransformStatus::Succeeded {
        match semantic_hash(&record.script_hash, &inputs) {
            Ok(hash) => record.semantic_hash = Some(hash),
            Err(error) => {
                record.status = TransformStatus::Failed;
                record.error_code = Some(error.code);
                failure = Some(error);
            }
        }
    }

    let attempt = register(project_dir, record, result_source, evidence_source)?;
    // Retention must never fail the run that just registered (ADR-016).
    let _ = prune_transforms(project_dir);
    Ok(TransformAttempt {
        message: attempt
            .message
            .or_else(|| failure.map(|failure| failure.message)),
        record: attempt.record,
    })
}

/// Registers one ad-hoc SQL pass as a transform record.
///
/// The result, if any, is copied into the transform directory exactly like a
/// declared node's product, so the catalog resolves both kinds identically.
pub fn register_adhoc(
    project_dir: &Path,
    mut record: TransformRecord,
    result_source: Option<&Path>,
) -> Result<TransformAttempt, WorkspaceError> {
    if record.status == TransformStatus::Succeeded && record.semantic_hash.is_none() {
        match semantic_hash(&record.script_hash, &record.inputs) {
            Ok(hash) => record.semantic_hash = Some(hash),
            Err(error) => {
                record.status = TransformStatus::Failed;
                record.error_code = Some(error.code);
                let attempt = register(project_dir, record, None, None)?;
                // Retention must never fail the query that just registered.
                let _ = prune_transforms(project_dir);
                return Ok(TransformAttempt {
                    record: attempt.record,
                    message: Some(error.message),
                });
            }
        }
    }
    let attempt = register(project_dir, record, result_source, None)?;
    // Retention must never fail the query that just registered.
    let _ = prune_transforms(project_dir);
    Ok(attempt)
}

/// Semantic identity of a result: the implementation hash plus the exact
/// inputs. Inputs carrying an upstream semantic hash therefore propagate
/// upstream content (ADR-016 decision six).
fn semantic_hash(script_hash: &str, inputs: &[TransformInput]) -> Result<String, TransformFailure> {
    let encoded = serde_json::to_vec(inputs).map_err(|error| {
        TransformFailure::new(
            ErrorCode::Internal,
            format!("inputs cannot be encoded: {error}"),
        )
    })?;
    let mut hasher = Sha256::new();
    hasher.update(script_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(encoded);
    Ok(format!("{:x}", hasher.finalize()))
}
