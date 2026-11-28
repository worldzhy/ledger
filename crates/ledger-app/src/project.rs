//! Project-level operations shared by the IPC layer: snapshot restore,
//! snapshot usage, project-switch cleanup and the first-screen snapshot.
//!
//! Every mutating operation takes the same workspace lock as a run (ADR-004),
//! so a restore can never interleave with an execution or a context scan.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_agent_runtime::{
    detect, execute as execution, image, project_dir_summary as project_summary,
    snapshot as engine_snapshot,
};
use ledger_types::{
    AppSnapshot, EngineKind, LanguagePreference, Locale, ResourceLimits, SelfCheckReport,
    SnapshotUsage,
};
use tokio::sync::Mutex;

use crate::blocking::blocking;
use crate::{report_covers, Error};

/// The persisted settings the first screen renders.
pub struct SnapshotRequest {
    pub engine: Option<EngineKind>,
    pub project_dir: Option<String>,
    pub projects: Vec<String>,
    pub limits: ResourceLimits,
    pub language: LanguagePreference,
    pub locale: Locale,
}

/// Project mutations that must share the run lock.
pub struct ProjectService {
    project_dir: Option<PathBuf>,
    lock: Arc<Mutex<()>>,
}

impl ProjectService {
    pub fn new(project_dir: Option<PathBuf>, lock: Arc<Mutex<()>>) -> Self {
        Self { project_dir, lock }
    }

    /// Rolls the project directory back to the snapshot taken before `run_id`.
    pub async fn restore_snapshot(&self, run_id: &str) -> Result<(), Error> {
        let project_dir = self
            .project_dir
            .clone()
            .ok_or_else(|| Error::invalid_request("select a workspace first"))?;
        let run_id = run_id.to_string();
        let _project_dir = self.lock.lock().await;
        blocking(move || {
            let root = Path::new(&project_dir);
            let record = execution::find_run(root, &run_id)?;
            let info = record.snapshot.ok_or_else(|| {
                ledger_agent_runtime::EngineError::InvalidSnapshot(format!(
                    "run `{run_id}` has no snapshot"
                ))
            })?;
            engine_snapshot::restore(root, &info)
        })
        .await?
        .map_err(Error::from)
    }

    /// Disk usage of the snapshots kept under `.ledger/snapshots`.
    pub async fn snapshot_usage(&self) -> Result<SnapshotUsage, Error> {
        let Some(project_dir) = self.project_dir.clone() else {
            return Ok(SnapshotUsage { count: 0, bytes: 0 });
        };
        blocking(move || engine_snapshot::usage(&project_dir))
            .await?
            .map_err(Error::from)
    }
}

/// Drops stale staging left behind by a previous project in this workspace.
///
/// Cleanup is best effort: a missed file only costs space, and a failed switch
/// would be worse than a leftover directory.
pub async fn cleanup_stale_staging(root: PathBuf) -> Result<(), Error> {
    blocking(move || ledger_workspace::dataset::cleanup_stale_staging(&root))
        .await?
        .map_err(|error| Error::internal(error.to_string()))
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
            self_check.filter(|report| report_covers(report, engine, digest))
        }
        _ => None,
    };

    let project_dir_summary = request.project_dir.as_deref().and_then(|path| {
        let root = Path::new(path);
        if root.is_dir() {
            project_summary::summarize(root).ok()
        } else {
            None
        }
    });

    let runs = request
        .project_dir
        .as_deref()
        .map(|path| execution::list_runs(Path::new(path), 10).unwrap_or_default())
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
        project_dir_summary,
        limits: request.limits,
        runs,
        language: request.language,
        locale: request.locale,
    }
}
