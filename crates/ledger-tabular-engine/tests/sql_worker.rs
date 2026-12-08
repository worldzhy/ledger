use std::io::Write;
use std::process::{Command, Stdio};

use ledger_tabular_protocol::{
    WorkerEnvelope, WorkerQueryRequest, WorkerQueryResponse, WorkerRequest, PROTOCOL_VERSION,
};

#[test]
fn protocol_handshake_reports_the_build_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_ledger-tabular-engine"))
        .arg("--protocol-version")
        .output()
        .expect("protocol handshake");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        PROTOCOL_VERSION.to_string()
    );
}

#[test]
fn query_command_runs_through_the_real_worker() {
    let directory = tempfile::tempdir().expect("temp");
    let result = directory.path().join("result.parquet");
    let request = WorkerRequest::Query(WorkerQueryRequest {
        sql: String::from("SELECT 1 AS id, 'worker' AS source"),
        inputs: Vec::new(),
        result_path: result.display().to_string(),
        max_rows: 10,
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_ledger-tabular-engine"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&serde_json::to_vec(&request).expect("request"))
        .expect("write request");
    let output = child.wait_with_output().expect("worker output");
    assert!(
        output.status.success(),
        "worker stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: WorkerEnvelope<WorkerQueryResponse> =
        serde_json::from_slice(&output.stdout).expect("response");
    let WorkerEnvelope::Succeeded(response) = envelope else {
        panic!("worker returned a failure");
    };
    assert_eq!(response.row_count, 1);
    assert_eq!(response.schema.len(), 2);
    assert!(result.is_file());
}
