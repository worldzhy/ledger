use ledger_db::{TaskRunPhase, TaskRunRow, TaskRunStatus};

use super::status::settle_run_status;
use super::store::get_task_run_row;

/// Seeds a deliverable run row without a task (keeps the FK to `task` out
/// of the picture).
fn seed_run(project_dir: &std::path::Path, task_run_id: &str, status: TaskRunStatus) {
    let row = TaskRunRow {
        task_run_id: task_run_id.to_string(),
        task_id: None,
        phase: TaskRunPhase::Deliverable,
        status,
        inputs: None,
        initiated_by: serde_json::json!({"kind": "user"}),
        retry_of: None,
        started_at: String::from("2026-12-01T00:00:00Z"),
        finished_at: None,
        error_code: None,
        plan: None,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref: None,
    };
    ledger_db::run_sync(project_dir, move |pool| {
        let row = row.clone();
        Box::pin(async move {
            ledger_db::insert_task_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .expect("seed deliverable run");
}

fn seed_sink(
    project_dir: &std::path::Path,
    task_run_id: &str,
    node_id: &str,
    status: &str,
    impact: Option<i64>,
    written: Option<i64>,
) {
    let plan = serde_json::json!({"connectionId": "conn", "targetTable": node_id});
    let impact = impact.map(|rows| serde_json::json!({"affectedRows": rows}));
    let task_run_id = task_run_id.to_string();
    let node_id = node_id.to_string();
    let status = status.to_string();
    let written = written.filter(|_| status == ledger_db::DELIVERABLE_COMPLETED);
    ledger_db::run_sync(project_dir, move |pool| {
        let task_run_id = task_run_id.clone();
        let node_id = node_id.clone();
        let status = status.clone();
        Box::pin(async move {
            ledger_db::record_deliverable(
                &pool,
                &task_run_id,
                &node_id,
                &plan,
                None,
                impact.as_ref(),
                &status,
                None,
                "2026-12-01T00:00:00Z",
                None,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            // Only a completed sink carries a written-row count; stamping
            // the others through the same call would mark them completed.
            if let Some(written) = written {
                ledger_db::stamp_deliverable_executed(
                    &pool,
                    &task_run_id,
                    &node_id,
                    written,
                    &plan,
                    None,
                    None,
                    "2026-12-01T00:00:00Z",
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            }
            Ok(())
        })
    })
    .expect("seed sink");
}

fn temp_project(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ledger-{label}-{}",
        ledger_parquet_catalog::new_record_id()
    ));
    std::fs::create_dir_all(&dir).expect("create project dir");
    dir
}

fn run_status(project_dir: &std::path::Path, task_run_id: &str) -> TaskRunStatus {
    get_task_run_row(project_dir, task_run_id)
        .expect("read run")
        .expect("run row")
        .status
}

/// The run's status is the aggregate of its sinks: one failed sink fails the
/// run even though the other sink measured fine.
#[test]
fn one_failed_sink_fails_the_run() {
    let project_dir = temp_project("settle-failed");
    seed_run(&project_dir, "run-1", TaskRunStatus::AwaitingConfirmation);
    seed_sink(
        &project_dir,
        "run-1",
        "load-good",
        ledger_db::DELIVERABLE_AWAITING,
        Some(7),
        None,
    );
    seed_sink(
        &project_dir,
        "run-1",
        "load-bad",
        ledger_db::DELIVERABLE_FAILED,
        None,
        None,
    );

    settle_run_status(&project_dir, "run-1", None, None).expect("settle");

    let row = get_task_run_row(&project_dir, "run-1")
        .expect("read")
        .expect("row");
    assert_eq!(row.status, TaskRunStatus::Failed);
    assert!(row.finished_at.is_some());
    let _ = std::fs::remove_dir_all(&project_dir);
}

/// Every sink completing completes the run and folds their written rows.
#[test]
fn every_sink_completed_completes_the_run() {
    let project_dir = temp_project("settle-completed");
    seed_run(&project_dir, "run-2", TaskRunStatus::Running);
    seed_sink(
        &project_dir,
        "run-2",
        "load-a",
        ledger_db::DELIVERABLE_COMPLETED,
        Some(7),
        Some(7),
    );
    seed_sink(
        &project_dir,
        "run-2",
        "load-b",
        ledger_db::DELIVERABLE_COMPLETED,
        Some(35),
        Some(35),
    );

    settle_run_status(&project_dir, "run-2", None, None).expect("settle");

    let row = get_task_run_row(&project_dir, "run-2")
        .expect("read")
        .expect("row");
    assert_eq!(row.status, TaskRunStatus::Completed);
    assert_eq!(row.written_rows, Some(42));
    let _ = std::fs::remove_dir_all(&project_dir);
}

/// Approving one sink leaves the run awaiting the other; the second
/// approval keeps it waiting for the execute pass, not for approval.
#[test]
fn approving_every_sink_leaves_the_run_awaiting_execution() {
    let project_dir = temp_project("settle-approved");
    seed_run(&project_dir, "run-3", TaskRunStatus::AwaitingConfirmation);
    seed_sink(
        &project_dir,
        "run-3",
        "load-a",
        ledger_db::DELIVERABLE_APPROVED,
        Some(7),
        None,
    );
    seed_sink(
        &project_dir,
        "run-3",
        "load-b",
        ledger_db::DELIVERABLE_AWAITING,
        Some(35),
        None,
    );

    settle_run_status(&project_dir, "run-3", None, None).expect("settle");
    assert_eq!(
        run_status(&project_dir, "run-3"),
        TaskRunStatus::AwaitingConfirmation
    );

    seed_sink(
        &project_dir,
        "run-3",
        "load-b",
        ledger_db::DELIVERABLE_APPROVED,
        Some(35),
        None,
    );
    settle_run_status(&project_dir, "run-3", None, None).expect("settle");
    assert_eq!(
        run_status(&project_dir, "run-3"),
        TaskRunStatus::AwaitingConfirmation
    );
    let _ = std::fs::remove_dir_all(&project_dir);
}
