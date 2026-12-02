//! Task run orchestration and the run gate (ADR-018 decision three).
//!
//! Everything that must hold before a workspace command reaches the engine
//! lives here: engine selection, image readiness, self-check coverage, the
//! workspace lock and the dependency cache location. The IPC layer only maps
//! parameters onto these calls.

use std::path::PathBuf;
use std::sync::Arc;

use ledger_agent_runtime::{detect, execute as execution, image};
use ledger_types::{EngineKind, RunRecord, RunRequest, SelfCheckReport};
use tokio::sync::Mutex;

use crate::blocking::blocking;
use crate::Error;

/// Inputs the host supplies for one run: the selected engine, the self-check
/// captured when the caller started, the persisted self-check and the cache
/// directory that holds prepared dependencies.
pub struct RunEnvironment {
    pub engine: Option<EngineKind>,
    pub self_check: Option<SelfCheckReport>,
    pub persisted_self_check: Option<SelfCheckReport>,
    pub deps_cache: PathBuf,
}

/// Application service for project runs.
#[derive(Clone)]
pub struct RunService {
    lock: Arc<Mutex<()>>,
    execution: Arc<dyn Execution>,
}

/// Host state that must hold before any run reaches the engine.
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
    async fn prepare(&self) -> Result<Prepared, Error>;
    async fn run(&self, prepared: Prepared, request: RunRequest) -> Result<RunRecord, Error>;
}

/// Container-backed execution.
struct ContainerExecution {
    engine: Option<EngineKind>,
    self_check: Option<SelfCheckReport>,
    persisted_self_check: Option<SelfCheckReport>,
    deps_cache: PathBuf,
}

#[async_trait::async_trait]
impl Execution for ContainerExecution {
    /// Checks engine, base image and self-check coverage.
    async fn prepare(&self) -> Result<Prepared, Error> {
        let engine = self
            .engine
            .ok_or_else(|| Error::invalid_request("select a container engine first"))?;

        let outcome = blocking(move || image::ensure_image(engine))
            .await?
            .map_err(Error::from)?;
        // A self-check captured before the caller started must still count, so
        // both the captured and the persisted report are consulted.
        let covered = [self.self_check.as_ref(), self.persisted_self_check.as_ref()]
            .into_iter()
            .flatten()
            .any(|report| report_covers(report, engine, &outcome.digest));
        if !covered {
            return Err(Error::invalid_request(
                "environment check has not passed; prepare the environment first",
            ));
        }

        let version = blocking(move || detect::engine_version(engine))
            .await?
            .map_err(Error::from)?;
        Ok(Prepared {
            engine,
            version,
            digest: outcome.digest,
        })
    }

    async fn run(&self, prepared: Prepared, request: RunRequest) -> Result<RunRecord, Error> {
        let deps_root = self.deps_cache.clone();
        blocking(move || {
            execution::execute(
                prepared.engine,
                &prepared.version,
                image::BASE_IMAGE,
                &prepared.digest,
                &deps_root,
                &request,
            )
        })
        .await?
        .map_err(Error::from)
    }
}

impl RunService {
    pub fn new(lock: Arc<Mutex<()>>, environment: RunEnvironment) -> Self {
        let execution = Arc::new(ContainerExecution {
            engine: environment.engine,
            self_check: environment.self_check,
            persisted_self_check: environment.persisted_self_check,
            deps_cache: environment.deps_cache,
        });
        Self { lock, execution }
    }

    /// Resolves the run gate (engine selected, base image ready, self-check
    /// covers it) and returns the resolved engine/image coordinates, without
    /// running a full workspace-snapshotting execute. DAG transform nodes use
    /// this to gate [`ledger_agent_runtime::execute_minimal`]; the workspace
    /// lock is acquired by the caller around the minimal run itself.
    pub async fn prepare(&self) -> Result<Prepared, Error> {
        self.execution.prepare().await
    }

    /// Runs a command through the gate shared by manual and tool triggers.
    pub async fn execute(&self, request: RunRequest) -> Result<RunRecord, Error> {
        let prepared = self.execution.prepare().await?;
        // Runs mutate the workspace while snapshots and scans read it; keep one
        // workspace-mutating operation at a time (ADR-004).
        let _project_dir = self.lock.lock().await;
        self.execution.run(prepared, request).await
    }

    #[cfg(test)]
    fn with_execution(lock: Arc<Mutex<()>>, execution: Arc<dyn Execution>) -> Self {
        Self { lock, execution }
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
    struct RecordingExecution {
        lock: Arc<Mutex<()>>,
        running: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl Execution for RecordingExecution {
        async fn prepare(&self) -> Result<Prepared, Error> {
            Ok(Prepared {
                engine: EngineKind::Docker,
                version: String::from("28.5.1"),
                digest: String::from("sha256:test"),
            })
        }

        async fn run(&self, _prepared: Prepared, request: RunRequest) -> Result<RunRecord, Error> {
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
        let lock = Arc::new(Mutex::new(()));
        let running = Arc::new(tokio::sync::Notify::new());
        let recorder = Arc::new(RecordingExecution {
            lock: lock.clone(),
            running: running.clone(),
        });
        let service = RunService::with_execution(lock.clone(), recorder);
        let request = RunRequest {
            project_dir: String::from("/workspace"),
            command: String::from("python pipeline.py"),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            task_id: None,
            run_id: None,
        };

        let started = {
            let service = service.clone();
            tokio::spawn(async move { service.execute(request).await })
        };
        // The recorder's `run` asserts the lock is held, so if we reach the
        // notify the gate has already acquired it.
        running.notified().await;

        // A second workspace-mutating operation must wait on the lock.
        let waiter = {
            let lock = lock.clone();
            tokio::spawn(async move {
                let _guard = lock.lock().await;
                1
            })
        };

        let record = started.await.expect("join").expect("execute");
        assert_eq!(record.exit_code, Some(0));
        assert!(
            lock.try_lock().is_ok(),
            "the lock is released after execute"
        );
        assert_eq!(waiter.await.expect("join"), 1);
    }
}
