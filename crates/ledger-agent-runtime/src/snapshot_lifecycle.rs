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
        let info = execute::find_snapshot(root.as_path(), &run_id)?;
        let snapshot_id = info.id.clone();
        let content_root = root.clone();
        let (files, versions) = ledger_db::run_sync(&root, move |pool| {
            Box::pin(async move {
                let files = ledger_db::list_run_snapshot_files(&pool, &snapshot_id).await?;
                let content = ledger_db::ContentStore::new(&content_root, pool).await?;
                let mut versions = std::collections::BTreeMap::new();
                for file in files
                    .iter()
                    .filter(|file| file.kind == ledger_db::SnapshotFileKind::Generated)
                {
                    content
                        .generated_path(&file.logical_path, &file.content_hash)
                        .await?;
                    if versions
                        .insert(file.logical_path.clone(), file.content_hash.clone())
                        .is_some()
                    {
                        return Err(ledger_db::DbError::Conflict(format!(
                            "duplicate generated snapshot path `{}`",
                            file.logical_path
                        )));
                    }
                }
                Ok((files, versions.into_iter().collect::<Vec<_>>()))
            })
        })?;

        // Neither Root nor Generated current changes until both complete
        // snapshot manifests and every referenced object have validated.
        snapshot::restore(&root, &info, &files)?;
        let content_root = root.clone();
        ledger_db::run_sync(&root, move |pool| {
            Box::pin(async move {
                let content = ledger_db::ContentStore::new(&content_root, pool).await?;
                content.restore_generated(&versions, "snapshot").await?;
                let _ = content.reclaim_unreferenced_generated().await;
                Ok(())
            })
        })?;
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_db::{ContentStore, SnapshotFileKind, SnapshotFileRow};
    use ledger_types::{EngineKind, NetworkPolicy, OutputStream, RunRecord, SnapshotInfo};

    fn run_record(snapshot: SnapshotInfo) -> RunRecord {
        RunRecord {
            id: snapshot.id.clone(),
            started_at: String::from("2026-01-01T00:00:00Z"),
            finished_at: String::from("2026-01-01T00:00:00Z"),
            duration_ms: 0,
            engine: EngineKind::Docker,
            engine_version: String::from("test"),
            image: String::from("test"),
            image_digest: String::from("test"),
            mounts: Vec::new(),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: String::from("test"),
            task_id: None,
            working_directory: String::from("/workspace"),
            exit_code: Some(0),
            timed_out: false,
            stdout: OutputStream {
                path: String::from("stdout"),
                inline: None,
                bytes: 0,
            },
            stderr: OutputStream {
                path: String::from("stderr"),
                inline: None,
                bytes: 0,
            },
            artifacts: Vec::new(),
            content_hash: String::from("run"),
            dependency_lock_hash: None,
            snapshot: Some(snapshot),
            dependencies: None,
            verification: None,
            deliver: None,
        }
    }

    #[tokio::test]
    async fn invalid_generated_snapshot_preserves_root_and_current() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(root.join("data.txt"), "original").expect("root file");
        let captured = snapshot::capture(root, "run-1").expect("snapshot");
        let pool = ledger_db::open(root).await.expect("open db");
        let store = ContentStore::new(root, pool.clone()).await.expect("store");
        let before = store
            .put_generated("report.txt", b"before", "test", None, None)
            .await
            .expect("snapshot Generated version");
        let current = store
            .put_generated("report.txt", b"current", "test", None, None)
            .await
            .expect("current Generated version");
        let object = store
            .generated_path(&before.logical_path, &before.current_hash)
            .await
            .expect("snapshot object");
        let mut files = captured.files.clone();
        files.push(SnapshotFileRow {
            kind: SnapshotFileKind::Generated,
            logical_path: before.logical_path.clone(),
            content_hash: before.current_hash.clone(),
        });
        ledger_db::insert_run(&pool, &run_record(captured.info), &files)
            .await
            .expect("insert run");

        std::fs::write(root.join("data.txt"), "changed").expect("change root");
        tokio::fs::write(object, b"tampered")
            .await
            .expect("tamper Generated object");

        restore_snapshot(root, "run-1")
            .await
            .expect_err("tampered snapshot must fail");

        assert_eq!(
            std::fs::read_to_string(root.join("data.txt")).expect("root remains current"),
            "changed"
        );
        let current_after = store
            .get_generated("report.txt")
            .await
            .expect("read current")
            .expect("current remains present");
        assert_eq!(current_after.current_hash, current.current_hash);
    }
}
