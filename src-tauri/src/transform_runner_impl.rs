//! Container-backed [`TransformRunner`] for DAG transform nodes (ADR-033).
//!
//! Agent-generated SQL/Python must never run in the trusted host process, so
//! each transform node is executed in a sandboxed container via
//! [`ledger_agent_runtime::execute_minimal`]. The host writes a manifest and
//! the path-translated agent code into a per-node work dir before starting the
//! container; this runner mounts only the declared inputs (read-only) and that
//! work dir (read-write), enforces `--network none` / `--cap-drop ALL` / a
//! read-only rootfs, and independently reads back the container's status.

use std::path::PathBuf;

use ledger_agent_runtime::execute::{build_run_id, execute_minimal, MinimalRunRequest};
use ledger_agent_runtime::image;
use ledger_agent_runtime::run_gate::Execution;
use ledger_types::MountSpec;
use ledger_workspace::transform_runner::{
    container_input_path, TransformRunError, TransformRunOutcome, TransformRunRequest,
    TransformRunner,
};
use tauri::{AppHandle, Manager};

use crate::commands::run_execution;
use crate::AppState;

/// Runs each DAG transform node in a sandboxed container. Constructed once and
/// stored in [`AppState`]; the [`AppHandle`] lets it resolve the run gate and
/// the workspace lock at execution time.
pub struct TransformContainerRunner {
    pub app: AppHandle,
}

#[async_trait::async_trait]
impl TransformRunner for TransformContainerRunner {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        // Gate: engine selected, base image ready, self-check covers it. Reuse
        // the same gate as manual/tool-triggered runs so transforms cannot
        // bypass environment preparation.
        let execution = {
            let state = self.app.state::<AppState>();
            let self_check = state
                .self_check
                .lock()
                .map_err(|_| TransformRunError::new("state lock poisoned".to_string()))?
                .clone();
            run_execution(&self.app, &state, self_check).map_err(|error| {
                TransformRunError::new(format!("prepare transform environment: {}", error.message))
            })?
        };
        let prepared = execution
            .prepare()
            .await
            .map_err(|error| TransformRunError::new(error.to_string()))?;

        // Transforms mutate the workspace (write output parquet under tmp/dag);
        // serialize with snapshots/scans and other runs (ADR-004). Clone the
        // lock Arc so the tauri State guard can be dropped immediately.
        let workspace_lock = {
            let state = self.app.state::<AppState>();
            state.project_dir_lock.clone()
        };
        let _workspace_guard = workspace_lock.lock().await;

        let work_dir = request.work_dir.clone();
        let stdout_path = work_dir.join("stdout.log");
        let stderr_path = work_dir.join("stderr.log");
        let container_name = format!("ledger-transform-{}", build_run_id());

        // Mount whitelist: declared inputs read-only under /work/inputs, and the
        // single work dir read-write at /work. Nothing else — no workspace, no
        // credentials, no home dir. execute_minimal enforces --network none,
        // --cap-drop ALL and a read-only rootfs on top of this.
        let mounts = build_mounts(&request);

        let limits = request.limits;
        let command = String::from("python3 /usr/local/bin/ledger-transform-runner.py");
        let stdout_for_run = stdout_path.clone();
        let stderr_for_run = stderr_path.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            execute_minimal(MinimalRunRequest {
                engine: prepared.engine,
                engine_version: &prepared.version,
                image: image::BASE_IMAGE,
                image_digest: &prepared.digest,
                mounts: &mounts,
                workdir: "/work",
                command: &command,
                env: &[],
                limits,
                container_name: &container_name,
                stdout_path: &stdout_for_run,
                stderr_path: &stderr_for_run,
            })
        })
        .await
        .map_err(|error| TransformRunError::new(format!("join transform container: {error}")))?
        .map_err(|error| TransformRunError::new(format!("transform container run: {error}")))?;

        let stderr_tail = read_tail(&stderr_path);
        // Fail-closed: do not trust a zero exit alone — the container writes a
        // status.json we consult independently.
        let status_ok = read_status_ok(&work_dir);
        let exit_code = match (status_ok, outcome.exit_code) {
            (true, code) => code,
            (false, _) => Some(1),
        };

        Ok(TransformRunOutcome {
            exit_code,
            timed_out: outcome.timed_out,
            stderr_tail,
        })
    }
}

/// Builds the mount whitelist for one transform run.
fn build_mounts(request: &TransformRunRequest) -> Vec<MountSpec> {
    let mut mounts = Vec::with_capacity(request.input_paths.len() + 1);
    for (index, input) in request.input_paths.iter().enumerate() {
        mounts.push(MountSpec {
            host_path: input.to_string_lossy().into_owned(),
            container_path: container_input_path(index, input),
            read_only: true,
        });
    }
    mounts.push(MountSpec {
        host_path: request.work_dir.to_string_lossy().into_owned(),
        container_path: String::from("/work"),
        read_only: false,
    });
    mounts
}

/// Reads `status.json` the container entry point writes; returns true only when
/// the file parses and reports `ok: true`.
fn read_status_ok(work_dir: &std::path::Path) -> bool {
    let bytes = match std::fs::read(work_dir.join("status.json")) {
        Ok(bytes) => bytes,
        Err(_) => return false,
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .map(|value| value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false))
        .unwrap_or(false)
}

/// Last ~2000 chars of a file, for surfacing container stderr in errors.
fn read_tail(path: &PathBuf) -> String {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return String::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    let chars: Vec<char> = text.trim().chars().collect();
    chars[chars.len().saturating_sub(2000)..].iter().collect()
}
