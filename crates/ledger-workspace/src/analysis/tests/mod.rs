use super::*;
use ledger_types::{
    AnalysisFlowRef, AnalysisInput, AnalysisRecord, AnalysisStatus, ColumnSchema, Initiator,
    LogicalType, RecordKind, RecordRef, RepeatableTask, ReviewStatus, ScalarValue, TableRef,
    TaskAnalysisSpec, TaskParameter, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::ErrorCode;
use crate::store;

mod inputs;
mod retention;
mod review;

pub(super) fn task_with_analysis(requires_review: bool) -> RepeatableTask {
    RepeatableTask {
        id: String::from("task-1"),
        name: String::from("phone-dedupe"),
        command: String::from("python3 dedupe.py"),
        network: ledger_types::NetworkPolicy::Disabled,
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

pub(super) fn write_parquet(path: &Path) {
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
    let batch = ledger_parquet_io::record_batch(&columns, &rows).expect("batch");
    let mut sink = ledger_parquet_io::BatchSink::create(path, &columns).expect("sink");
    sink.write(&batch).expect("write");
    sink.finish().expect("finish");
}

pub(super) fn text(value: &str) -> Option<ScalarValue> {
    Some(ScalarValue::String(value.to_string()))
}

pub(super) fn text_column(name: &str) -> ColumnSchema {
    ColumnSchema {
        name: name.to_string(),
        logical_type: LogicalType::String,
        nullable: false,
    }
}

pub(super) fn write_table_file(
    path: &Path,
    columns: &[ColumnSchema],
    rows: &[Vec<Option<ScalarValue>>],
) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    let batch = ledger_parquet_io::record_batch(columns, rows).expect("batch");
    let mut sink = ledger_parquet_io::BatchSink::create(path, columns).expect("sink");
    sink.write(&batch).expect("write");
    sink.finish().expect("finish");
}

/// A reviewable candidate-pair result: stable row ids plus the pair.
pub(super) fn write_reviewable_result(path: &Path) {
    let columns = vec![text_column(REVIEW_ROW_ID_COLUMN), text_column("email")];
    let rows = vec![
        vec![text("r1"), text("a@x.com")],
        vec![text("r2"), text("a@x.com")],
    ];
    write_table_file(path, &columns, &rows);
}

pub(super) fn write_evidence(path: &Path, ids: &[&str]) {
    let columns = vec![text_column(REVIEW_ROW_ID_COLUMN), text_column("reason")];
    let rows: Vec<Vec<Option<ScalarValue>>> = ids
        .iter()
        .map(|id| vec![text(id), text("domain match")])
        .collect();
    write_table_file(path, &columns, &rows);
}

pub(super) fn prepare_worker() {
    if std::env::var_os("LEDGER_QUERY_BIN").is_some() {
        return;
    }
    let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name);
    assert!(
        candidate.is_file(),
        "build ledger-tabular-engine or set LEDGER_QUERY_BIN before running analysis preview tests"
    );
    std::env::set_var("LEDGER_QUERY_BIN", candidate);
}

pub(super) fn register_reviewable(project_dir: &Path) -> AnalysisRecord {
    write_reviewable_result(&project_dir.join("outputs/result.parquet"));
    write_evidence(&project_dir.join("outputs/evidence.parquet"), &["r1", "r2"]);
    register_from_run(
        project_dir,
        &task_with_analysis(true),
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register reviewable")
    .record
}

pub(super) fn run_context(exit_code: Option<i32>) -> RunContext<'static> {
    RunContext {
        id: "run-1",
        started_at: "2026-01-01T00:00:00Z",
        finished_at: "2026-01-01T00:00:01Z",
        exit_code,
        timed_out: false,
        retry_of: None,
    }
}

pub(super) fn task_with_inputs(inputs_path: &str) -> RepeatableTask {
    let mut task = task_with_analysis(false);
    task.analysis.as_mut().expect("analysis").inputs_path = Some(inputs_path.to_string());
    task
}

pub(super) fn write_inputs_manifest(path: &Path, inputs: &[AnalysisInput]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    let json = serde_json::to_vec(inputs).expect("serialize inputs");
    fs::write(path, json).expect("write inputs manifest");
}

#[test]
fn failed_run_records_without_result() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();

    let attempt = register_from_run(
        project_dir,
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
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let mut params_a = BTreeMap::new();
    params_a.insert("threshold".to_string(), "0.8".to_string());
    let mut params_b = BTreeMap::new();
    params_b.insert("threshold".to_string(), "0.9".to_string());

    let a = register_from_run(
        project_dir,
        &task_with_analysis(false),
        run_context(Some(0)),
        &params_a,
    )
    .expect("a")
    .record;
    let b = register_from_run(
        project_dir,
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
fn implementation_files_participate_in_the_script_hash() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    fs::create_dir_all(project_dir.join("scripts")).expect("dirs");
    fs::write(project_dir.join("scripts/dedupe.py"), b"print('a')").expect("script");

    let task = || {
        let mut task = task_with_analysis(false);
        task.analysis
            .as_mut()
            .expect("analysis")
            .implementation_paths = vec![String::from("scripts/dedupe.py")];
        task
    };

    let before = register_from_run(project_dir, &task(), run_context(Some(0)), &BTreeMap::new())
        .expect("before")
        .record;

    fs::write(project_dir.join("scripts/dedupe.py"), b"print('b')").expect("script");
    let after = register_from_run(project_dir, &task(), run_context(Some(0)), &BTreeMap::new())
        .expect("after")
        .record;

    assert_ne!(before.flow.script_hash, after.flow.script_hash);
    assert_ne!(before.semantic_hash, after.semantic_hash);

    // A declared implementation file that is missing fails the record.
    fs::remove_file(project_dir.join("scripts/dedupe.py")).expect("remove");
    let missing = register_from_run(project_dir, &task(), run_context(Some(0)), &BTreeMap::new())
        .expect("missing")
        .record;
    assert_eq!(missing.status, AnalysisStatus::Failed);
    assert_eq!(missing.error_code, Some(ErrorCode::ResourceNotFound));
}

#[test]
fn retry_records_point_at_the_previous_analysis() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let first = register_from_run(
        project_dir,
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
        project_dir,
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
    let project_dir = root.path();
    let valid = task_with_analysis(false).analysis.expect("analysis");
    assert!(validate_spec(project_dir, &valid).is_ok());

    let mut absolute = valid.clone();
    absolute.result_path = String::from("/tmp/result.parquet");
    assert!(validate_spec(project_dir, &absolute).is_err());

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
    assert!(validate_spec(project_dir, &duplicate).is_err());
}

pub(super) fn stored_record(
    id: &str,
    started_at: &str,
    inputs: Vec<AnalysisInput>,
) -> AnalysisRecord {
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
