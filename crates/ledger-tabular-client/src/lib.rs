//! One-shot client for the query worker. Native failures stay outside the
//! control plane; every request has a deadline and a bounded response.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use ledger_error_codes::ErrorCode;
use ledger_tabular_protocol::{
    WorkerDiffRequest, WorkerDiffResponse, WorkerEnvelope, WorkerError, WorkerPreviewRequest,
    WorkerQueryRequest, WorkerQueryResponse, WorkerRequest, PROTOCOL_VERSION,
};
use ledger_types::ArtifactPreview;
use serde::de::DeserializeOwned;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub fn diff(request: &WorkerDiffRequest) -> Result<WorkerDiffResponse, WorkerError> {
    run(&WorkerRequest::Diff(request.clone()), REQUEST_TIMEOUT)
}

pub fn preview(request: &WorkerPreviewRequest) -> Result<ArtifactPreview, WorkerError> {
    run(&WorkerRequest::Preview(request.clone()), REQUEST_TIMEOUT)
}

pub fn query(request: &WorkerQueryRequest) -> Result<WorkerQueryResponse, WorkerError> {
    run(&WorkerRequest::Query(request.clone()), REQUEST_TIMEOUT)
}

fn run<T: DeserializeOwned>(request: &WorkerRequest, timeout: Duration) -> Result<T, WorkerError> {
    let binary = worker_binary()
        .ok_or_else(|| internal("query worker binary not found; set LEDGER_TABULAR_ENGINE_BIN"))?;
    check_worker_protocol(&binary)?;
    execute(Command::new(binary), request, timeout)
}

fn check_worker_protocol(binary: &Path) -> Result<(), WorkerError> {
    let output = Command::new(binary)
        .arg("--protocol-version")
        .output()
        .map_err(|error| internal(format!("failed to start query worker handshake: {error}")))?;
    validate_worker_protocol(output.status, &output.stdout)
}

fn validate_worker_protocol(status: ExitStatus, stdout: &[u8]) -> Result<(), WorkerError> {
    let expected = PROTOCOL_VERSION.to_string();
    if status.success() && String::from_utf8_lossy(stdout).trim() == expected {
        return Ok(());
    }
    Err(internal(format!(
        "query worker protocol mismatch: expected {expected}; the worker must come from the same application build"
    )))
}

fn execute<T: DeserializeOwned>(
    mut command: Command,
    request: &WorkerRequest,
    timeout: Duration,
) -> Result<T, WorkerError> {
    let payload = serde_json::to_vec(request).map_err(|error| internal(error.to_string()))?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| internal(format!("failed to start query worker: {error}")))?;

    let mut stdin = child.stdin.take().expect("piped worker stdin");
    if let Err(error) = stdin.write_all(&payload) {
        terminate(&mut child);
        return Err(internal(format!(
            "failed to write query worker request: {error}"
        )));
    }
    drop(stdin);

    let stdout = child.stdout.take().expect("piped worker stdout");
    let stderr = child.stderr.take().expect("piped worker stderr");
    let stdout_reader = thread::spawn(move || read_bounded(stdout, MAX_STDOUT_BYTES));
    let stderr_reader = thread::spawn(move || read_bounded(stderr, MAX_STDERR_BYTES));

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= timeout => {
                timed_out = true;
                let _ = child.kill();
                break child.wait();
            }
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(error) => {
                terminate(&mut child);
                break Err(error);
            }
        }
    };

    let stdout = collect(stdout_reader);
    let stderr = collect(stderr_reader);
    if timed_out {
        return Err(WorkerError {
            code: ErrorCode::Timeout,
            message: format!(
                "query worker exceeded its {} ms deadline",
                timeout.as_millis()
            ),
        });
    }
    let status =
        status.map_err(|error| internal(format!("failed to wait for query worker: {error}")))?;
    let stdout = stdout?;
    let stderr = stderr?;
    if stdout.exceeded || stderr.exceeded {
        return Err(internal("query worker response exceeded its size limit"));
    }
    decode_response(&stdout.bytes, status)
}

fn decode_response<T: DeserializeOwned>(
    stdout: &[u8],
    status: ExitStatus,
) -> Result<T, WorkerError> {
    match serde_json::from_slice::<WorkerEnvelope<T>>(stdout) {
        Ok(WorkerEnvelope::Succeeded(response)) if status.success() => Ok(response),
        Ok(WorkerEnvelope::Succeeded(_)) => Err(internal(format!(
            "query worker returned success but exited with {status}"
        ))),
        Ok(WorkerEnvelope::Failed(error)) => Err(error),
        Err(error) if status.success() => {
            Err(internal(format!("invalid query worker response: {error}")))
        }
        Err(_) => Err(internal(format!(
            "query worker exited with {status} without a valid response"
        ))),
    }
}

struct Captured {
    bytes: Vec<u8>,
    exceeded: bool,
}

fn read_bounded(mut reader: impl Read, limit: usize) -> std::io::Result<Captured> {
    let mut bytes = Vec::new();
    let mut exceeded = false;
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) <= limit {
            bytes.extend_from_slice(&buffer[..read]);
        } else {
            exceeded = true;
            let remaining = limit.saturating_sub(bytes.len());
            bytes.extend_from_slice(&buffer[..remaining]);
        }
    }
    Ok(Captured { bytes, exceeded })
}

fn collect(reader: thread::JoinHandle<std::io::Result<Captured>>) -> Result<Captured, WorkerError> {
    reader
        .join()
        .map_err(|_| internal("query worker output reader panicked"))?
        .map_err(|error| internal(format!("failed to read query worker output: {error}")))
}

fn terminate(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn internal(message: impl Into<String>) -> WorkerError {
    WorkerError {
        code: ErrorCode::Internal,
        message: message.into(),
    }
}

fn worker_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("LEDGER_TABULAR_ENGINE_BIN") {
        return Some(PathBuf::from(path));
    }
    let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
    let current = std::env::current_exe().ok()?;
    let directory = current.parent()?;
    [directory.join(&name), directory.parent()?.join(&name)]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use std::process;

    use ledger_types::{DiffCounts, SchemaDelta};

    use super::*;

    fn request() -> WorkerRequest {
        WorkerRequest::Diff(WorkerDiffRequest {
            left_path: String::from("left.parquet"),
            right_path: String::from("right.parquet"),
            key_columns: Vec::new(),
            result_path: String::from("result.parquet"),
        })
    }

    fn fixture(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        command.args([
            "--exact",
            "tests::worker_fixture",
            "--nocapture",
            "--quiet",
            "--test-threads=1",
        ]);
        command.env("LEDGER_QUERY_WORKER_FIXTURE", mode);
        command
    }

    #[test]
    fn worker_fixture() {
        let Ok(mode) = std::env::var("LEDGER_QUERY_WORKER_FIXTURE") else {
            return;
        };
        match mode.as_str() {
            "malformed" => emit_and_exit(String::from("not-json"), 0),
            "crash" => process::exit(2),
            "timeout" => thread::sleep(Duration::from_secs(10)),
            _ => {}
        }
    }

    fn emit_and_exit(body: String, code: i32) -> ! {
        let mut stdout = std::io::stdout();
        writeln!(stdout, "{body}").expect("write fixture");
        stdout.flush().expect("flush fixture");
        process::exit(code)
    }

    #[test]
    fn decodes_a_typed_success() {
        let envelope = WorkerEnvelope::Succeeded(WorkerDiffResponse {
            key_columns: Vec::new(),
            schema_delta: SchemaDelta::default(),
            counts: DiffCounts::default(),
            output_hash: String::from("logical"),
            result_hash: String::from("result"),
        });
        let body = serde_json::to_vec(&envelope).expect("envelope");
        let status = fixture("idle").output().expect("fixture").status;
        let response: WorkerDiffResponse = decode_response(&body, status).expect("success");
        assert_eq!(response.output_hash, "logical");
    }

    #[test]
    fn returns_a_worker_failure_even_with_nonzero_exit() {
        let envelope = WorkerEnvelope::<WorkerDiffResponse>::Failed(WorkerError {
            code: ErrorCode::InvalidRequest,
            message: String::from("bad request"),
        });
        let body = serde_json::to_vec(&envelope).expect("envelope");
        let status = fixture("crash").output().expect("fixture").status;
        let error = decode_response::<WorkerDiffResponse>(&body, status).expect_err("failure");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.message, "bad request");
    }

    #[test]
    fn malformed_output_is_an_internal_error() {
        let error =
            execute::<WorkerDiffResponse>(fixture("malformed"), &request(), Duration::from_secs(1))
                .expect_err("malformed");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(error.message.contains("invalid query worker response"));
    }

    #[test]
    fn a_worker_crash_does_not_panic_the_caller() {
        let error =
            execute::<WorkerDiffResponse>(fixture("crash"), &request(), Duration::from_secs(1))
                .expect_err("crash");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(error.message.contains("without a valid response"));
    }

    #[test]
    fn a_timeout_kills_and_reaps_the_worker() {
        let started = Instant::now();
        let error = execute::<WorkerDiffResponse>(
            fixture("timeout"),
            &request(),
            Duration::from_millis(30),
        )
        .expect_err("timeout");
        assert_eq!(error.code, ErrorCode::Timeout);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn an_incompatible_worker_fails_the_startup_handshake() {
        let status = fixture("idle").output().expect("fixture").status;
        let error = validate_worker_protocol(status, b"2\n").expect_err("protocol mismatch");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(error.message.contains("protocol mismatch"));
        assert!(error.message.contains("same application build"));
    }

    #[test]
    fn a_missing_binary_returns_an_error() {
        let mut command = Command::new("/path/that/does/not/exist/ledger-tabular-engine");
        command.arg("--version");
        let error = execute::<WorkerDiffResponse>(command, &request(), Duration::from_secs(1))
            .expect_err("missing binary");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(error.message.contains("failed to start query worker"));
    }

    #[test]
    fn oversized_output_is_bounded() {
        let input = vec![b'x'; MAX_STDOUT_BYTES + 1];
        let captured = read_bounded(input.as_slice(), MAX_STDOUT_BYTES).expect("read");
        assert!(captured.exceeded);
        assert_eq!(captured.bytes.len(), MAX_STDOUT_BYTES);
    }
}
