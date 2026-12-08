//! Injected container execution surface for DAG transform nodes (ADR-033).
//!
//! `ledger-workspace` cannot depend on `ledger-agent-runtime` — the runtime
//! depends on this crate, so the reverse would be a cycle. The executor
//! therefore invokes transform containers through this trait. The Tauri layer
//! provides the real implementation; tests use an in-memory mock.

use std::path::PathBuf;

use ledger_types::ResourceLimits;

use crate::error::{workspace_error, WorkspaceError};
use ledger_error_codes::ErrorCode;

/// Container location for one declared input. Parquet retains the original
/// `/work/inputs/<index>.parquet` contract; other workspace formats keep their
/// basename under an indexed directory so scripts can consume CSV/XLSX files.
pub fn container_input_path(index: usize, host_path: &std::path::Path) -> String {
    if host_path
        .extension()
        .is_some_and(|extension| extension == "parquet")
    {
        return format!("/work/inputs/{index}.parquet");
    }
    let name = host_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("input");
    format!("/work/inputs/{index}/{name}")
}

/// What kind of agent-generated transform a container run executes.
#[derive(Debug, Clone)]
pub enum TransformKind {
    /// Agent-generated DuckDB SQL. Any host absolute-path literals in the
    /// query have already been translated to container paths by the caller.
    Sql { query: String },
    /// Agent-generated Python script. Any host absolute-path literals have
    /// already been translated to container paths by the caller.
    Python { script: String },
}

/// Everything the container needs to run one transform node.
///
/// All paths are host paths. The implementation mounts `input_paths` read-only
/// and `work_dir` read-write into the container, writes the translated agent
/// code and a manifest into `work_dir`, runs the container entry point, and
/// reads back `output_path` + a status file.
#[derive(Debug, Clone)]
pub struct TransformRunRequest {
    /// Host paths of the upstream parquet inputs this node may read.
    pub input_paths: Vec<PathBuf>,
    /// Host path of the work directory the container writes into (mounted rw).
    pub work_dir: PathBuf,
    /// Host path the output parquet is expected at (inside `work_dir`).
    pub output_path: PathBuf,
    pub kind: TransformKind,
    pub limits: ResourceLimits,
}

/// Result of one transform container run.
#[derive(Debug, Clone)]
pub struct TransformRunOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Tail of the container's stderr, surfaced in failure messages.
    pub stderr_tail: String,
}

/// Failure of a transform container run, decoupled from the runtime crate's
/// `AgentRuntimeError` so this trait stays free of that dependency.
#[derive(Debug, thiserror::Error)]
#[error("transform container failed: {message}")]
pub struct TransformRunError {
    pub message: String,
}

impl TransformRunError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<TransformRunError> for WorkspaceError {
    fn from(error: TransformRunError) -> Self {
        workspace_error(ErrorCode::InvalidRequest, error.message)
    }
}

/// Runs one transform node inside a sandboxed container.
///
/// The DAG command/executor boundary owns workspace serialization. The runner
/// is called while that boundary's workspace guard is held and must not acquire
/// the same lock again; Tokio mutexes are not reentrant.
///
/// Implementations must enforce ADR-002 / ADR-033: `--network none`, no
/// credentials in the container, and only the declared inputs + work dir
/// mounted.
#[async_trait::async_trait]
pub trait TransformRunner: Send + Sync {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError>;
}
