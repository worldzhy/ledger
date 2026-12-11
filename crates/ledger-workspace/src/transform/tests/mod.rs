use super::*;
use ledger_types::{
    ColumnSchema, DatasetRef, EntryAction, Initiator, LogicalType, RecordKind, RecordRef,
    ResolutionAction, ReviewAction, ScalarValue, TransformAttempt, TransformInput, TransformRecord,
    TransformStatus, DETERMINATION_COLUMN, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ErrorCode;
use crate::store;

mod inputs;
mod retention;
mod review;

pub(super) fn seed_declared_run(project_dir: &Path, task_run_id: &str) {
    let project = project_dir.to_path_buf();
    let task_run_id = task_run_id.to_string();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            if ledger_db::get_task_run(&pool, &task_run_id)
                .await?
                .is_some()
            {
                return Ok(());
            }
            let task_id = format!("task-{task_run_id}");
            ledger_db::insert_task(
                &pool,
                &ledger_db::TaskRow {
                    task_id: task_id.clone(),
                    name: String::from("Transform test"),
                    command: String::new(),
                    network: String::from("disabled"),
                    origin_run_id: String::new(),
                    provenance: None,
                    description: String::from("Transform test"),
                    description_revision: 0,
                    dag: None,
                    dag_description_revision: None,
                    status: String::from("deliverable"),
                    pinned: false,
                    created_at: String::from("2026-01-01T00:00:00Z"),
                },
            )
            .await?;
            ledger_db::insert_task_run(
                &pool,
                &ledger_db::TaskRunRow {
                    task_run_id,
                    task_id: Some(task_id),
                    phase: ledger_db::TaskRunPhase::Deliverable,
                    status: ledger_db::TaskRunStatus::Completed,
                    inputs: None,
                    initiated_by: serde_json::json!({"kind": "user"}),
                    retry_of: None,
                    started_at: String::from("2026-01-01T00:00:00Z"),
                    finished_at: Some(String::from("2026-01-01T00:00:01Z")),
                    error_code: None,
                    plan: None,
                    approved_row_impact: None,
                    rerun_row_impact: None,
                    second_gate_passed: None,
                    written_rows: None,
                    reconciliation: None,
                    dag_state: None,
                    source_ref: None,
                },
            )
            .await
        })
    })
    .expect("seed declared task run");
}

/// Registers one transform product for the tests. Defaults to
/// `outputs/result.parquet`; `None` means the transform produced no result.
pub(super) fn register_output(
    project_dir: &Path,
    result: Option<PathBuf>,
    evidence: Option<PathBuf>,
    inputs: Vec<TransformInput>,
    requires_review: bool,
) -> TransformAttempt {
    let result_path = result.unwrap_or_else(|| project_dir.join("outputs/result.parquet"));
    seed_declared_run(project_dir, "run-1");
    register_transform(
        project_dir,
        RegisterTransform {
            node_id: "transform-1",
            task_run_id: "run-1",
            result_path: &result_path,
            evidence_path: evidence.as_deref(),
            implementation: "SELECT 1",
            inputs,
            requires_review,
            reviewable_columns: vec![String::from("email")],
            retry_of: None,
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
        },
    )
    .expect("register transform")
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

/// Evidence keyed by position: no row-id column, one row per result row.
pub(super) fn write_positional_evidence(path: &Path, reasons: &[&str]) {
    let columns = vec![text_column("reason")];
    let rows: Vec<Vec<Option<ScalarValue>>> =
        reasons.iter().map(|reason| vec![text(reason)]).collect();
    write_table_file(path, &columns, &rows);
}

pub(super) fn register_reviewable(project_dir: &Path) -> TransformRecord {
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_reviewable_result(&result);
    write_evidence(&evidence, &["r1", "r2"]);
    register_output(project_dir, Some(result), Some(evidence), Vec::new(), true).record
}

#[test]
fn failed_transform_records_without_result() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();

    let attempt = register_output(project_dir, None, None, Vec::new(), true);

    let record = attempt.record;
    assert_eq!(record.status, TransformStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
    assert!(record.result_hash.is_none());
    assert!(record.semantic_hash.is_none());
    assert!(record.review_counts.is_none());
    assert!(attempt
        .message
        .as_deref()
        .unwrap_or_default()
        .contains("no result file"));
}

#[test]
fn failed_transform_record_commit_reclaims_new_result_and_evidence() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_parquet(&result);
    write_evidence(&evidence, &["r1", "r2"]);
    let result_hash = ledger_types::sha256_hex(&fs::read(&result).expect("result bytes"));
    let evidence_hash = ledger_types::sha256_hex(&fs::read(&evidence).expect("evidence bytes"));
    seed_declared_run(project_dir, "run-1");
    let project = project_dir.to_path_buf();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            sqlx::query(
                "CREATE TRIGGER reject_transform_record BEFORE INSERT ON transform_run
                 BEGIN SELECT RAISE(ABORT, 'record blocked'); END",
            )
            .execute(&pool)
            .await?;
            Ok(())
        })
    })
    .expect("reject transform record");

    register_transform(
        project_dir,
        RegisterTransform {
            node_id: "transform-1",
            task_run_id: "run-1",
            result_path: &result,
            evidence_path: Some(&evidence),
            implementation: "SELECT 1",
            inputs: Vec::new(),
            requires_review: false,
            reviewable_columns: Vec::new(),
            retry_of: None,
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
        },
    )
    .expect_err("record commit failure");

    for hash in [result_hash, evidence_hash] {
        assert!(!ledger_parquet_catalog::parquet_file(project_dir, &hash)
            .expect("parquet path")
            .exists());
    }
}

#[test]
fn different_implementations_change_semantic_hash() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    seed_declared_run(project_dir, "run-1");

    let register = |implementation: &str| {
        register_transform(
            project_dir,
            RegisterTransform {
                node_id: "transform-1",
                task_run_id: "run-1",
                result_path: &project_dir.join("outputs/result.parquet"),
                evidence_path: None,
                implementation,
                inputs: Vec::new(),
                requires_review: false,
                reviewable_columns: Vec::new(),
                retry_of: None,
                started_at: "2026-01-01T00:00:00Z",
                finished_at: "2026-01-01T00:00:01Z",
            },
        )
        .expect("register")
        .record
    };

    let a = register("SELECT 1");
    let b = register("SELECT 2");
    assert_ne!(a.script_hash, b.script_hash);
    assert_ne!(a.semantic_hash, b.semantic_hash);
}

#[test]
fn retry_records_point_at_the_previous_transform() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let first = register_output(project_dir, None, None, Vec::new(), false).record;
    seed_declared_run(project_dir, "run-2");
    let expected = RecordRef {
        kind: RecordKind::Transform,
        id: first.transform_id.clone(),
    };
    let retry = register_transform(
        project_dir,
        RegisterTransform {
            node_id: "transform-1",
            task_run_id: "run-2",
            result_path: &project_dir.join("outputs/result.parquet"),
            evidence_path: None,
            implementation: "SELECT 1",
            inputs: Vec::new(),
            requires_review: false,
            reviewable_columns: Vec::new(),
            retry_of: Some(expected.clone()),
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
        },
    )
    .expect("retry")
    .record;

    assert_eq!(retry.retry_of, Some(expected));
    assert_eq!(retry.inputs, Vec::new());
}

pub(super) fn stored_record(
    id: &str,
    started_at: &str,
    inputs: Vec<TransformInput>,
) -> TransformRecord {
    TransformRecord {
        transform_id: id.to_string(),
        task_id: String::from("task-1"),
        node_id: String::from("transform"),
        parent_run_id: String::from("run-1"),
        name: String::from("transform"),
        implementation: String::from("SELECT 1"),
        script_hash: String::from("s"),
        requires_review: false,
        reviewable_columns: Vec::new(),
        inputs,
        schema: None,
        row_count: None,
        bytes: None,
        result_hash: None,
        semantic_hash: None,
        evidence_hash: None,
        review_counts: None,
        status: TransformStatus::Failed,
        error_code: Some(ErrorCode::Internal),
        initiated_by: Initiator::Manual,
        retry_of: None,
        started_at: started_at.to_string(),
        finished_at: started_at.to_string(),
    }
}
