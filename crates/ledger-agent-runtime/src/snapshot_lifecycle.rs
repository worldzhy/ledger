//! Workspace snapshot lifecycle: restore, disk usage, first-screen snapshot
//! assembly and staging cleanup.
//!
//! All mutating functions expect the caller to hold the workspace lock
//! (ADR-004). agent-runtime does not own host lifecycle primitives such as
//! lock management — the host is responsible for serializing workspace-mutating
//! operations.

use std::path::{Path, PathBuf};

use ledger_types::{
    AppSnapshot, EngineKind, LanguagePreference, Locale, ResourceLimits, SelfCheckReport,
    SnapshotUsage,
};

use crate::detect;
use crate::error::AgentRuntimeError;
use crate::execute;
use crate::image;
use crate::project_dir_summary;
use crate::snapshot;

/// The persisted settings the first screen renders.
pub struct SnapshotRequest {
    pub engine: Option<EngineKind>,
    pub project_dir: Option<String>,
    pub projects: Vec<String>,
    pub projects_root: String,
    pub limits: ResourceLimits,
    pub language: LanguagePreference,
    pub locale: Locale,
}

/// Rolls the project directory back to the snapshot taken before `run_id`.
///
/// The caller must hold the workspace lock (ADR-004).
pub async fn restore_snapshot(project_dir: &Path, run_id: &str) -> Result<(), AgentRuntimeError> {
    let run_id = run_id.to_string();
    let root = project_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let record = execute::find_run(root.as_path(), &run_id)?;
        let info = record.snapshot.ok_or_else(|| {
            AgentRuntimeError::InvalidSnapshot(format!("run `{run_id}` has no snapshot"))
        })?;
        snapshot::restore(root.as_path(), &info)
    })
    .await
    .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))?
}

/// Disk usage of the snapshots kept under `.ledger/snapshots`.
pub async fn snapshot_usage(
    project_dir: Option<PathBuf>,
) -> Result<SnapshotUsage, AgentRuntimeError> {
    let Some(project_dir) = project_dir else {
        return Ok(SnapshotUsage { count: 0, bytes: 0 });
    };
    tokio::task::spawn_blocking(move || snapshot::usage(&project_dir))
        .await
        .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))?
}

/// Drops stale staging left behind by a previous project in this workspace.
///
/// Cleanup is best effort: a missed file only costs space, and a failed switch
/// would be worse than a leftover directory.
pub async fn cleanup_stale_staging(root: PathBuf) -> Result<(), AgentRuntimeError> {
    tokio::task::spawn_blocking(move || ledger_parquet_catalog::cleanup_stale_staging(&root))
        .await
        .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))?
        .map_err(|error| AgentRuntimeError::DependencyFailed(error.to_string()))
}

/// Collects everything the first screen needs, without mutating the workspace.
pub fn build_snapshot(
    request: SnapshotRequest,
    self_check: Option<SelfCheckReport>,
) -> AppSnapshot {
    let engines = detect::detect_engines();
    let image_ready = request.engine.map(image::image_exists).unwrap_or(false);
    let image_digest = if image_ready {
        request
            .engine
            .and_then(|engine| image::image_digest(engine).ok())
    } else {
        None
    };
    let self_check = match (request.engine, image_digest.as_deref()) {
        (Some(engine), Some(digest)) => {
            self_check.filter(|report| report_covers_local(report, engine, digest))
        }
        _ => None,
    };

    let project_dir_summary = request.project_dir.as_deref().and_then(|path| {
        let root = Path::new(path);
        if root.is_dir() {
            project_dir_summary::summarize(root).ok()
        } else {
            None
        }
    });

    let runs = request
        .project_dir
        .as_deref()
        .map(|path| execute::list_runs(Path::new(path), 10).unwrap_or_default())
        .unwrap_or_default();

    AppSnapshot {
        engines,
        selected_engine: request.engine,
        base_image: String::from(image::BASE_IMAGE),
        image_ready,
        image_digest,
        self_check,
        project_dir: request.project_dir,
        projects: request.projects,
        projects_root: request.projects_root,
        project_dir_summary,
        limits: request.limits,
        runs,
        language: request.language,
        locale: request.locale,
    }
}

/// Local copy of run_gate::report_covers so snapshot_lifecycle stays internally
/// coherent without cross-module re-exports.
fn report_covers_local(report: &SelfCheckReport, engine: EngineKind, digest: &str) -> bool {
    report.passed
        && report.engine == engine
        && report.image == image::BASE_IMAGE
        && report.image_digest == digest
}
