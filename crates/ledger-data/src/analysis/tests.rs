use super::*;
use ledger_core::{
    AnalysisFlowRef, AnalysisInput, AnalysisRecord, AnalysisStatus, ColumnSchema, Initiator,
    LogicalType, RecordKind, RecordRef, RepeatableTask, ReviewStatus, ScalarValue, TableRef,
    TaskAnalysisSpec, TaskParameter, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::ErrorCode;
use crate::store;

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
            write_back_plan: None,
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
    assert!(record.semantic_hash.is_some());
    assert_eq!(record.flow.script_hash.len(), 64);
    let counts = record.review_counts.expect("review counts");
    assert_eq!(counts.pending, 2);
    assert_eq!(counts.accepted + counts.rejected + counts.deferred, 0);

    // The status column is appended and initialized to pending.
    let schema = ledger_batch::read_schema(&dir(workspace, &record.analysis_id).join(RESULT_FILE))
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
    assert_eq!(record.error_code, Some(ErrorCode::InvalidRequest));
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
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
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
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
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
    assert_eq!(record.error_code, Some(ErrorCode::Internal));
    assert!(record.result_ref.is_none());
    assert!(record.semantic_hash.is_none());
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
    assert!(register_from_run(root.path(), &task, run_context(Some(0)), &BTreeMap::new()).is_err());
}

#[test]
fn different_params_change_param_hash_and_semantic_hash() {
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
    assert_ne!(a.semantic_hash, b.semantic_hash);
}

#[test]
fn registers_and_validates_workspace_file_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let workspace = root.path();
    // A deterministic normalization flow: a raw contacts parquet is the
    // input; the run writes a normalized result plus an inputs manifest.
    write_parquet(&workspace.join("inputs/contacts.parquet"));
    write_parquet(&workspace.join("outputs/result.parquet"));
    let input_hash = store::hash_file(&workspace.join("inputs/contacts.parquet")).expect("hash");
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
    assert!(record.semantic_hash.is_some());
    // Same flow/params without declared inputs yields a different logical hash.
    let without = register_from_run(
        workspace,
        &task_with_analysis(false),
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register without inputs")
    .record;
    assert_ne!(record.semantic_hash, without.semantic_hash);
}

#[test]
fn different_inputs_change_semantic_hash() {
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
    assert_ne!(a.semantic_hash, b.semantic_hash);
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
    assert_eq!(record.error_code, Some(ErrorCode::InputChanged));
    assert!(record.inputs.is_empty());
    assert!(record.semantic_hash.is_none());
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
    assert_eq!(record.error_code, Some(ErrorCode::Internal));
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
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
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
        semantic_hash: first.semantic_hash.clone().expect("logical hash"),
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
        semantic_hash: "0".repeat(64),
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
    assert_eq!(third.error_code, Some(ErrorCode::ResourceNotFound));

    // A prior result whose semantic hash no longer matches is a changed input.
    let stale = AnalysisInput::AnalysisResult {
        analysis_id: first.analysis_id.clone(),
        semantic_hash: "0".repeat(64),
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
    assert_eq!(fourth.error_code, Some(ErrorCode::InputChanged));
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
    assert_ne!(before.semantic_hash, after.semantic_hash);

    // A declared implementation file that is missing fails the record.
    fs::remove_file(workspace.join("scripts/dedupe.py")).expect("remove");
    let missing = register_from_run(workspace, &task(), run_context(Some(0)), &BTreeMap::new())
        .expect("missing")
        .record;
    assert_eq!(missing.status, AnalysisStatus::Failed);
    assert_eq!(missing.error_code, Some(ErrorCode::ResourceNotFound));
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
        write_back_plan: None,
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
        semantic_hash: None,
        evidence_ref: None,
        review_counts: None,
        status: AnalysisStatus::Failed,
        error_code: Some(ErrorCode::Internal),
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
                semantic_hash: String::from("h"),
            }],
        ),
    )
    .expect("write");

    prune_analyses(workspace).expect("prune");

    assert!(dir(workspace, &oldest).join(MANIFEST_FILE).is_file());
    assert!(!dir(workspace, "a01").join(MANIFEST_FILE).is_file());
}
