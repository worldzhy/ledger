//! Analysis result records produced by project-defined flows (ADR-016).
//!
//! A run that is part of a task declaring `analysis` writes its result and
//! evidence Parquet to workspace-relative paths. After the run, the control
//! plane ingests those files into `.ledger/analyses/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ledger_core::{
    AnalysisFlowRef, AnalysisInput, AnalysisRecord, AnalysisStatus, Initiator, RepeatableTask,
    ReviewCounts,
};
use sha2::{Digest, Sha256};

use crate::error::ToolError;
use crate::store;

pub const ANALYSES_DIR: &str = "analyses";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";
pub const EVIDENCE_FILE: &str = "evidence.parquet";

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
/// analysis directory and recomputing their content hashes.
pub fn register(
    workspace: &Path,
    mut record: AnalysisRecord,
    result_source: Option<&Path>,
    evidence_source: Option<&Path>,
) -> Result<AnalysisRecord, ToolError> {
    store::validate_id(&record.analysis_id)?;
    let target = dir(workspace, &record.analysis_id);
    store::ensure_dir(&target)?;

    if let Some(source) = result_source {
        let dest = target.join(RESULT_FILE);
        std::fs::copy(source, &dest)?;
        record.result_ref = Some(RESULT_FILE.to_string());
        record.result_hash = Some(store::hash_file(&dest)?);
    }
    if let Some(source) = evidence_source {
        let dest = target.join(EVIDENCE_FILE);
        std::fs::copy(source, dest)?;
        record.evidence_ref = Some(EVIDENCE_FILE.to_string());
    }

    // Every row of a reviewable result starts pending; review actions move rows
    // out of this bucket later (ADR-016 decision four). Only successful records
    // enter review — a failed or integrity-compromised run has no pending rows.
    if record.status == AnalysisStatus::Succeeded && record.flow.requires_review {
        if let Some(result_ref) = &record.result_ref {
            let rows = crate::batch::num_rows(&target.join(result_ref)).unwrap_or(0);
            record.review_counts = Some(ReviewCounts {
                pending: rows,
                accepted: 0,
                rejected: 0,
                deferred: 0,
            });
        }
    }

    let manifest = target.join(MANIFEST_FILE);
    store::write_json(&manifest, &record)?;
    Ok(record)
}

/// Minimal facts needed from a completed run to register its analysis result.
pub struct RunContext<'a> {
    pub id: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub exit_code: Option<i32>,
}

/// Builds and persists an analysis record from a task-declared flow and a
/// completed run (ADR-016 decisions two and three).
pub fn register_from_run(
    workspace: &Path,
    task: &RepeatableTask,
    run: RunContext<'_>,
    params: &BTreeMap<String, String>,
) -> Result<AnalysisRecord, ToolError> {
    let spec = task
        .analysis
        .as_ref()
        .ok_or_else(|| ToolError::InvalidRequest("task does not declare an analysis".into()))?;

    let mut status = if run.exit_code == Some(0) {
        AnalysisStatus::Succeeded
    } else {
        AnalysisStatus::Failed
    };
    let flow = AnalysisFlowRef {
        name: spec.name.clone(),
        script_hash: store::sha256_hex(task.command.as_bytes()),
        param_hash: param_hash(params),
        requires_review: spec.requires_review,
    };

    let result_source = existing_within(workspace, &spec.result_path)?;
    let evidence_source = match &spec.evidence_path {
        Some(relative) => existing_within(workspace, relative)?,
        None => None,
    };

    // A run may declare the inputs it consumed via a workspace-relative JSON
    // manifest. The control plane validates every ref (existence + hash where
    // the variant carries one); any failure voids the result's integrity
    // (ADR-016 stage 3, decision six).
    let (inputs, input_error) = match &spec.inputs_path {
        Some(relative) => match read_input_manifest(workspace, relative) {
            Ok(parsed) => match validate_inputs(workspace, &parsed) {
                Ok(()) => (parsed, None),
                Err(errors) => (Vec::new(), Some(errors.join("; "))),
            },
            Err(error) => (Vec::new(), Some(error.to_string())),
        },
        None => (Vec::new(), None),
    };
    if input_error.is_some() {
        status = AnalysisStatus::Failed;
    }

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
        error_code: if status == AnalysisStatus::Failed {
            input_error.or_else(|| Some(String::from("non-zero exit")))
        } else {
            None
        },
        initiated_by: Initiator::Manual,
        retry_of: None,
        run_id: Some(run.id.to_string()),
        started_at: run.started_at.to_string(),
        finished_at: run.finished_at.to_string(),
    };

    if status == AnalysisStatus::Succeeded {
        if let Some(ref source) = result_source {
            record.schema = crate::batch::read_schema(source).ok();
            record.row_count = crate::batch::num_rows(source).ok();
        }
        record.logical_hash = Some(logical_hash(&record.flow, &inputs, params));
    }

    register(
        workspace,
        record,
        result_source.as_deref(),
        evidence_source.as_deref(),
    )
}

/// Reads a run-declared manifest of `AnalysisInput` refs from a
/// workspace-relative path.
fn read_input_manifest(workspace: &Path, relative: &str) -> Result<Vec<AnalysisInput>, ToolError> {
    let path = store::resolve_within(workspace, relative)?;
    let bytes = std::fs::read(&path)?;
    let inputs = serde_json::from_slice(&bytes)?;
    Ok(inputs)
}

/// Validates that every declared input resolves to an existing artifact and
/// that content hashes match where the variant declares one. Returns all
/// violations so the caller can report them together.
fn validate_inputs(workspace: &Path, inputs: &[AnalysisInput]) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for input in inputs {
        if let Err(message) = validate_input(workspace, input) {
            errors.push(message);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_input(workspace: &Path, input: &AnalysisInput) -> Result<(), String> {
    match input {
        AnalysisInput::WorkspaceFile { path, sha256 } => {
            let resolved = store::resolve_within(workspace, path)
                .map_err(|error| format!("workspace file {path}: {error}"))?;
            if !resolved.is_file() {
                return Err(format!("workspace file not found: {path}"));
            }
            let actual = store::hash_file(&resolved)
                .map_err(|error| format!("workspace file {path}: {error}"))?;
            if actual != *sha256 {
                return Err(format!("workspace file hash mismatch: {path}"));
            }
            Ok(())
        }
        AnalysisInput::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory =
                crate::dataset::extraction_dir(workspace, connection_id, resource, extraction_id)
                    .map_err(|error| error.to_string())?;
            if !directory.join(crate::dataset::MANIFEST_FILE).is_file() {
                return Err(format!(
                    "extraction batch not found: {connection_id}/{resource}/{extraction_id}"
                ));
            }
            Ok(())
        }
        AnalysisInput::QueryResult { query_id, sha256 } => {
            let directory = crate::dataset::query_dir(workspace, query_id)
                .map_err(|error| error.to_string())?;
            let manifest = crate::dataset::read_query_manifest(&directory)
                .map_err(|error| format!("query result {query_id}: {error}"))?;
            if manifest.result_hash.as_deref() != Some(sha256) {
                return Err(format!("query result hash mismatch: {query_id}"));
            }
            Ok(())
        }
        AnalysisInput::AnalysisResult { analysis_id } => {
            store::validate_id(analysis_id).map_err(|error| error.to_string())?;
            if !dir(workspace, analysis_id).join(MANIFEST_FILE).is_file() {
                return Err(format!("analysis result not found: {analysis_id}"));
            }
            Ok(())
        }
    }
}

fn existing_within(workspace: &Path, relative: &str) -> Result<Option<PathBuf>, ToolError> {
    let resolved = store::resolve_within(workspace, relative)?;
    if resolved.is_file() {
        Ok(Some(resolved))
    } else {
        Ok(None)
    }
}

fn param_hash(params: &BTreeMap<String, String>) -> String {
    store::sha256_hex(&serde_json::to_vec(params).unwrap_or_default())
}

fn logical_hash(
    flow: &AnalysisFlowRef,
    inputs: &[AnalysisInput],
    params: &BTreeMap<String, String>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(flow.script_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(flow.param_hash.as_bytes());
    hasher.update([0u8]);
    hasher.update(serde_json::to_vec(params).unwrap_or_default());
    hasher.update([0u8]);
    hasher.update(serde_json::to_vec(inputs).unwrap_or_default());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::{ColumnSchema, LogicalType, ScalarValue, TaskAnalysisSpec};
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
        let batch = crate::batch::record_batch(&columns, &rows).expect("batch");
        let mut sink = crate::batch::BatchSink::create(path, &columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");
    }

    fn run_context(exit_code: Option<i32>) -> RunContext<'static> {
        RunContext {
            id: "run-1",
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
            exit_code,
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
        write_parquet(&workspace.join("outputs/result.parquet"));
        write_parquet(&workspace.join("outputs/evidence.parquet"));

        let record = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register");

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
        .expect("register");

        assert!(record.review_counts.is_none());
        assert_eq!(record.row_count, Some(2));
    }

    #[test]
    fn failed_run_records_without_result() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();

        let record = register_from_run(
            workspace,
            &task_with_analysis(true),
            run_context(Some(1)),
            &BTreeMap::new(),
        )
        .expect("register failed run");

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert_eq!(record.error_code.as_deref(), Some("non-zero exit"));
        assert!(record.result_ref.is_none());
        assert!(record.logical_hash.is_none());
        assert!(record.review_counts.is_none());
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
        .expect("a");
        let b = register_from_run(
            workspace,
            &task_with_analysis(false),
            run_context(Some(0)),
            &params_b,
        )
        .expect("b");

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
        let input = AnalysisInput::WorkspaceFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: input_hash,
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[input.clone()]);

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register");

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
        .expect("register without inputs");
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
            AnalysisInput::WorkspaceFile {
                path: file.to_string(),
                sha256,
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
        .expect("a");
        let b = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-b.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("b");
        assert_ne!(a.logical_hash, b.logical_hash);
    }

    #[test]
    fn tampered_input_hash_marks_record_failed() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("inputs/contacts.parquet"));
        write_parquet(&workspace.join("outputs/result.parquet"));
        let input = AnalysisInput::WorkspaceFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: "0".repeat(64),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[input]);

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register");

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert!(record.error_code.unwrap().contains("hash mismatch"));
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
        .expect("register");

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert!(record.error_code.is_some());
        assert!(record.inputs.is_empty());
    }

    #[test]
    fn missing_referenced_workspace_file_marks_failed() {
        let root = tempfile::tempdir().expect("temp dir");
        let workspace = root.path();
        write_parquet(&workspace.join("outputs/result.parquet"));
        let input = AnalysisInput::WorkspaceFile {
            path: String::from("inputs/missing.parquet"),
            sha256: "0".repeat(64),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[input]);

        let record = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("register");

        assert_eq!(record.status, AnalysisStatus::Failed);
        assert!(record.error_code.unwrap().contains("not found"));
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
        .expect("first");
        let valid = AnalysisInput::AnalysisResult {
            analysis_id: first.analysis_id.clone(),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs.json"), &[valid.clone()]);
        let second = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("second");
        assert_eq!(second.status, AnalysisStatus::Succeeded);
        assert_eq!(second.inputs, vec![valid]);

        // Referencing a nonexistent analysis fails validation.
        let bogus = AnalysisInput::AnalysisResult {
            analysis_id: String::from("does-not-exist"),
        };
        write_inputs_manifest(&workspace.join("outputs/inputs-bogus.json"), &[bogus]);
        let third = register_from_run(
            workspace,
            &task_with_inputs("outputs/inputs-bogus.json"),
            run_context(Some(0)),
            &BTreeMap::new(),
        )
        .expect("third");
        assert_eq!(third.status, AnalysisStatus::Failed);
        assert!(third
            .error_code
            .unwrap()
            .contains("analysis result not found"));
    }
}
