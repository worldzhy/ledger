//! Run gate: engine selection, base image readiness, self-check coverage,
//! and container execution orchestration.
//!
//! The `Execution` trait abstracts production (ContainerExecution) and test
//! (RecordingExecution) implementations, so the gate's ordering (prepare,
//! lock, execute) can be exercised without Docker. The workspace lock is
//! held by the caller (host), not by this module — agent-runtime does not
//! own host lifecycle primitives such as lock management.

use std::path::PathBuf;

use ledger_types::{EngineKind, RunRecord, RunRequest, SelfCheckReport};

use crate::detect;
use crate::error::AgentRuntimeError;
use crate::execute;
use crate::image;

/// Inputs the host supplies for one run gate.
pub struct RunEnvironment {
    pub engine: Option<EngineKind>,
    pub self_check: Option<SelfCheckReport>,
    pub persisted_self_check: Option<SelfCheckReport>,
    pub deps_cache: PathBuf,
}

/// Resolved engine/image coordinates ready for execution.
pub struct Prepared {
    pub engine: EngineKind,
    pub version: String,
    pub digest: String,
}

/// Engine work performed behind the run gate.
///
/// The production implementation talks to the container runtime; tests supply
/// a recorder so the gate's ordering (prepare, lock, execute) can be exercised
/// without Docker.
#[async_trait::async_trait]
pub trait Execution: Send + Sync {
    async fn prepare(&self) -> Result<Prepared, AgentRuntimeError>;
    async fn run(
        &self,
        prepared: Prepared,
        request: RunRequest,
    ) -> Result<RunRecord, AgentRuntimeError>;
}

/// Container-backed execution.
pub struct ContainerExecution {
    pub engine: Option<EngineKind>,
    pub self_check: Option<SelfCheckReport>,
    pub persisted_self_check: Option<SelfCheckReport>,
    pub deps_cache: PathBuf,
}

#[async_trait::async_trait]
impl Execution for ContainerExecution {
    /// Checks engine, base image and self-check coverage.
    async fn prepare(&self) -> Result<Prepared, AgentRuntimeError> {
        let engine = self.engine.ok_or_else(|| {
            AgentRuntimeError::InvalidRequest("select a container engine first".into())
        })?;

        let outcome = tokio::task::spawn_blocking(move || image::ensure_image(engine))
            .await
            .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))??;
        // A self-check captured before the caller started must still count, so
        // both the captured and the persisted report are consulted.
        let covered = [self.self_check.as_ref(), self.persisted_self_check.as_ref()]
            .into_iter()
            .flatten()
            .any(|report| report_covers(report, engine, &outcome.digest));
        if !covered {
            return Err(AgentRuntimeError::InvalidRequest(
                "environment check has not passed; prepare the environment first".into(),
            ));
        }

        let version = tokio::task::spawn_blocking(move || detect::engine_version(engine))
            .await
            .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))??;
        Ok(Prepared {
            engine,
            version,
            digest: outcome.digest,
        })
    }

    async fn run(
        &self,
        prepared: Prepared,
        request: RunRequest,
    ) -> Result<RunRecord, AgentRuntimeError> {
        let deps_root = self.deps_cache.clone();
        tokio::task::spawn_blocking(move || {
            execute::execute(
                prepared.engine,
                &prepared.version,
                image::BASE_IMAGE,
                &prepared.digest,
                &deps_root,
                &request,
            )
        })
        .await
        .map_err(|e| AgentRuntimeError::Io(std::io::Error::other(e.to_string())))?
    }
}

/// A stored self-check only covers the engine and image it was run against.
pub fn report_covers(report: &SelfCheckReport, engine: EngineKind, digest: &str) -> bool {
    report.passed
        && report.engine == engine
        && report.image == image::BASE_IMAGE
        && report.image_digest == digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{NetworkPolicy, OutputStream, ResourceLimits};

    fn report(engine: EngineKind, digest: &str, passed: bool) -> SelfCheckReport {
        SelfCheckReport {
            engine,
            engine_version: String::from("28.5.1"),
            image: String::from(image::BASE_IMAGE),
            image_digest: String::from(digest),
            passed,
            steps: Vec::new(),
            checked_at: String::new(),
        }
    }

    #[test]
    fn report_covers_only_the_matching_engine_and_digest() {
        let stored = report(EngineKind::Docker, "sha256:aaa", true);
        assert!(report_covers(&stored, EngineKind::Docker, "sha256:aaa"));
        assert!(!report_covers(&stored, EngineKind::Docker, "sha256:bbb"));
        assert!(!report_covers(&stored, EngineKind::Podman, "sha256:aaa"));

        let failed = report(EngineKind::Docker, "sha256:aaa", false);
        assert!(!report_covers(&failed, EngineKind::Docker, "sha256:aaa"));
    }

    fn run_record(request: &RunRequest) -> RunRecord {
        RunRecord {
            id: String::from("run-1"),
            started_at: String::from("2026-01-01T00:00:00Z"),
            finished_at: String::from("2026-01-01T00:00:01Z"),
            duration_ms: 1,
            engine: EngineKind::Docker,
            engine_version: String::from("28.5.1"),
            image: String::from(image::BASE_IMAGE),
            image_digest: String::from("sha256:test"),
            mounts: Vec::new(),
            network: request.network,
            limits: request.limits,
            command: request.command.clone(),
            task_id: request.task_id.clone(),
            working_directory: request.project_dir.clone(),
            exit_code: Some(0),
            timed_out: false,
            stdout: OutputStream {
                path: String::new(),
                inline: Some(String::new()),
                bytes: 0,
            },
            stderr: OutputStream {
                path: String::new(),
                inline: Some(String::new()),
                bytes: 0,
            },
            artifacts: Vec::new(),
            content_hash: String::new(),
            dependency_lock_hash: None,
            run_directory: String::new(),
            snapshot: None,
            dependencies: None,
            verification: None,
            deliver: None,
        }
    }

    /// Records that the gate handed it the workspace lock.
    pub struct RecordingExecution {
        pub lock: std::sync::Arc<tokio::sync::Mutex<()>>,
        pub running: std::sync::Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl Execution for RecordingExecution {
        async fn prepare(&self) -> Result<Prepared, AgentRuntimeError> {
            Ok(Prepared {
                engine: EngineKind::Docker,
                version: String::from("28.5.1"),
                digest: String::from("sha256:test"),
            })
        }

        async fn run(
            &self,
            _prepared: Prepared,
            request: RunRequest,
        ) -> Result<RunRecord, AgentRuntimeError> {
            assert!(
                self.lock.try_lock().is_err(),
                "execution must run under the workspace lock"
            );
            self.running.notify_one();
            Ok(run_record(&request))
        }
    }

    #[tokio::test]
    async fn manual_runs_take_the_workspace_lock_before_execute() {
        let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
        let running = std::sync::Arc::new(tokio::sync::Notify::new());
        let execution = std::sync::Arc::new(RecordingExecution {
            lock: lock.clone(),
            running: running.clone(),
        });

        // prepare (no lock needed)
        let prepared = execution.prepare().await.expect("prepare");

        // Host takes the lock before running.
        let record = {
            let lock = lock.clone();
            let execution = execution.clone();
            let request = RunRequest {
                project_dir: String::from("/workspace"),
                command: String::from("python pipeline.py"),
                network: NetworkPolicy::Disabled,
                limits: ResourceLimits::default(),
                task_id: None,
                run_id: None,
            };
            tokio::spawn(async move {
                let _guard = lock.lock().await;
                execution.run(prepared, request).await.expect("run")
            })
        };

        running.notified().await;
        let record = record.await.expect("join");
        assert_eq!(record.exit_code, Some(0));
    }
}
