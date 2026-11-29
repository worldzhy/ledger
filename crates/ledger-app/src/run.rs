//! Task run orchestration and the run gate (ADR-018 decision three).
//!
//! Everything that must hold before a workspace command reaches the engine
//! lives here: engine selection, image readiness, self-check coverage, the
//! workspace lock and the dependency cache location. The IPC layer only maps
//! parameters onto these calls.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_agent_runtime::{detect, execute as execution, image};
use ledger_types::{
    EngineKind, RecordKind, RecordRef, RepeatableTask, ResourceLimits, RunRecord, RunRequest,
    SelfCheckReport, TaskRunOutcome,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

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

/// What a start request asks to run.
pub enum RunTrigger {
    /// A saved task, by id.
    Task(String),
    /// Retry of the task that produced an analysis, by analysis id.
    AnalysisRetry(String),
}

/// Everything verified and locked before a run reaches the engine.
///
/// The command layer builds this synchronously so startup failures (no
/// workspace, missing task, engine not ready, lock already held) surface to
/// the caller immediately. The background task then only executes the run
/// behind the already-acquired lock.
pub struct PreparedStart {
    project_dir: PathBuf,
    task: RepeatableTask,
    retry_of: Option<RecordRef>,
    request: RunRequest,
    prepared: Prepared,
    /// Held for the whole background execution; dropped when the run finishes.
    _lock_guard: OwnedMutexGuard<()>,
}

/// Application service for project runs.
#[derive(Clone)]
pub struct RunService {
    project_dir: Option<PathBuf>,
    lock: Arc<Mutex<()>>,
    execution: Arc<dyn Execution>,
}

/// Host state that must hold before any run reaches the engine.
pub struct Prepared {
    engine: EngineKind,
    version: String,
    digest: String,
}

/// Engine work performed behind the run gate.
///
/// The production implementation talks to the container runtime; tests supply
/// a recorder so the gate's ordering (prepare, lock, execute, register) can be
/// exercised without Docker.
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
    pub fn new(
        project_dir: Option<PathBuf>,
        lock: Arc<Mutex<()>>,
        environment: RunEnvironment,
    ) -> Self {
        let execution = Arc::new(ContainerExecution {
            engine: environment.engine,
            self_check: environment.self_check,
            persisted_self_check: environment.persisted_self_check,
            deps_cache: environment.deps_cache,
        });
        Self {
            project_dir,
            lock,
            execution,
        }
    }

    #[cfg(test)]
    fn with_execution(
        project_dir: Option<PathBuf>,
        lock: Arc<Mutex<()>>,
        execution: Arc<dyn Execution>,
    ) -> Self {
        Self {
            project_dir,
            lock,
            execution,
        }
    }

    /// Runs a command through the gate shared by manual and tool triggers.
    pub async fn execute(&self, request: RunRequest) -> Result<RunRecord, Error> {
        let prepared = self.execution.prepare().await?;
        // Runs mutate the workspace while snapshots and scans read it; keep one
        // workspace-mutating operation at a time (ADR-004).
        let _project_dir = self.lock.lock().await;
        self.execution.run(prepared, request).await
    }

    /// Verifies every startup precondition **synchronously** and acquires the
    /// workspace lock, so the command layer can return startup failures to the
    /// caller immediately (no phantom runId for a run that never starts).
    ///
    /// Fails fast with `busy` when a workspace-mutating operation is already
    /// running, restoring the old synchronous "second trigger rejects" contract
    /// instead of silently queueing inside the spawned task.
    pub async fn try_prepare_start(
        &self,
        trigger: RunTrigger,
        preferred_run_id: Option<String>,
    ) -> Result<PreparedStart, Error> {
        let project_dir = self
            .project_dir
            .clone()
            .ok_or_else(|| Error::invalid_request("select a workspace first"))?;
        let (task, retry_of) = resolve(project_dir.clone(), trigger).await?;

        let request = RunRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            command: task.command.clone(),
            network: task.network,
            limits: ResourceLimits::default(),
            task_id: Some(task.id.clone()),
            run_id: preferred_run_id,
        };
        let prepared = self.execution.prepare().await?;

        let _lock_guard = self
            .lock
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::invalid_request("a run is already in progress for this project"))?;

        Ok(PreparedStart {
            project_dir,
            task,
            retry_of,
            request,
            prepared,
            _lock_guard,
        })
    }

    /// Executes a run that has already been verified and locked by
    /// `try_prepare_start`. Runs inside the spawned background task; the lock
    /// guard is held until the run is recorded, then dropped.
    pub async fn execute_prepared(
        &self,
        prepared_start: PreparedStart,
    ) -> Result<TaskRunOutcome, Error> {
        let PreparedStart {
            project_dir,
            task,
            retry_of,
            request,
            prepared,
            _lock_guard,
        } = prepared_start;

        let record = self.execution.run(prepared, request).await?;

        // Tasks declaring an analysis flow register a result from the run's
        // workspace-relative outputs (ADR-016). A registration failure must not
        // hide the run itself from the user, so it is reported beside the
        // record.
        let analysis = if task.analysis.is_some() {
            register(&project_dir, &task, &record, retry_of)
        } else {
            None
        };

        Ok(TaskRunOutcome {
            run: record,
            analysis,
        })
    }

    /// Runs a saved task, or retries the task behind an analysis.
    ///
    /// Retained for synchronous callers and tests; the IPC async path splits
    /// the same steps across `try_prepare_start` and `execute_prepared`.
    pub async fn start(
        &self,
        trigger: RunTrigger,
        preferred_run_id: Option<String>,
    ) -> Result<TaskRunOutcome, Error> {
        let prepared = self.try_prepare_start(trigger, preferred_run_id).await?;
        self.execute_prepared(prepared).await
    }
}

async fn resolve(
    project_dir: PathBuf,
    trigger: RunTrigger,
) -> Result<(RepeatableTask, Option<RecordRef>), Error> {
    match trigger {
        RunTrigger::Task(id) => {
            let task = blocking(move || load_task(&project_dir, &id)).await??;
            Ok((task, None))
        }
        RunTrigger::AnalysisRetry(id) => {
            blocking(move || resolve_retry(&project_dir, &id)).await?
        }
    }
}

fn load_task(project_dir: &Path, id: &str) -> Result<RepeatableTask, Error> {
    ledger_workspace::workbench::tasks::load(project_dir)
        .map_err(|error| Error::internal(error.to_string()))?
        .tasks
        .into_iter()
        .find(|task| task.id == id)
        .ok_or_else(|| Error::not_found("task not found"))
}

fn resolve_retry(
    project_dir: &Path,
    analysis_id: &str,
) -> Result<(RepeatableTask, Option<RecordRef>), Error> {
    let analysis = ledger_workspace::analysis::load_from_manifest(project_dir, analysis_id)
        .map_err(|error| Error::not_found(error.to_string()))?;
    let run_id = analysis
        .run_id
        .clone()
        .ok_or_else(|| Error::invalid_request("this analysis is not linked to a run"))?;
    let run = execution::find_run(project_dir, &run_id)?;
    let task_id = run
        .task_id
        .clone()
        .ok_or_else(|| Error::invalid_request("this analysis was not produced by a saved task"))?;
    let task = ledger_workspace::workbench::tasks::load(project_dir)
        .map_err(|error| Error::internal(error.to_string()))?
        .tasks
        .into_iter()
        .find(|task| task.id == task_id)
        .ok_or_else(|| Error::not_found("the task that produced this analysis is gone"))?;
    if task.analysis.is_none() {
        return Err(Error::invalid_request(
            "the task no longer declares an analysis flow",
        ));
    }

    let retry_of = Some(RecordRef {
        kind: RecordKind::Analysis,
        id: analysis_id.to_string(),
    });
    Ok((task, retry_of))
}

fn register(
    project_dir: &Path,
    task: &RepeatableTask,
    record: &RunRecord,
    retry_of: Option<RecordRef>,
) -> Option<ledger_types::AnalysisAttempt> {
    let params = task
        .analysis
        .as_ref()
        .map(ledger_workspace::analysis::params_from_spec)
        .unwrap_or_default();
    let context = ledger_workspace::analysis::RunContext {
        id: &record.id,
        started_at: &record.started_at,
        finished_at: &record.finished_at,
        exit_code: record.exit_code,
        timed_out: record.timed_out,
        retry_of,
    };
    match ledger_workspace::analysis::register_from_run(project_dir, task, context, &params) {
        Ok(attempt) => Some(attempt),
        Err(error) => {
            eprintln!(
                "analysis registration failed for run {}: {error}",
                record.id
            );
            None
        }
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
    use ledger_types::{EngineKind, NetworkPolicy, OutputStream, RepeatableTask, TaskAnalysisSpec};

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
            apply: None,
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
    async fn registration_finishes_before_the_workspace_lock_is_released() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path().to_path_buf();
        let task = RepeatableTask {
            id: String::from("task-1"),
            name: String::from("nightly"),
            command: String::from("python pipeline.py"),
            network: NetworkPolicy::Disabled,
            origin_run_id: String::from("run-0"),
            created_at: String::from("2026-01-01T00:00:00Z"),
            analysis: Some(TaskAnalysisSpec {
                name: String::from("sales"),
                requires_review: false,
                result_path: String::from("out/result.parquet"),
                evidence_path: None,
                inputs_path: None,
                implementation_paths: Vec::new(),
                params: Vec::new(),
                apply_plan: None,
            }),
        };
        ledger_workspace::workbench::tasks::add(&project_dir, task).expect("task");

        let lock = Arc::new(Mutex::new(()));
        let running = Arc::new(tokio::sync::Notify::new());
        let service = Arc::new(RunService::with_execution(
            Some(project_dir.clone()),
            lock.clone(),
            Arc::new(RecordingExecution {
                lock: lock.clone(),
                running: running.clone(),
            }),
        ));

        let started = {
            let service = service.clone();
            tokio::spawn(async move { service.start(RunTrigger::Task(String::from("task-1")), None).await })
        };
        // `run` only starts once the gate holds the lock, so the waiter queued
        // below can only acquire it after `start` has released it.
        running.notified().await;
        let waiter = {
            let lock = lock.clone();
            let project_dir = project_dir.clone();
            tokio::spawn(async move {
                let _guard = lock.lock().await;
                ledger_workspace::analysis::list_from_manifest(&project_dir)
                    .map(|records| records.len())
            })
        };

        let outcome = started.await.expect("join").expect("start");
        assert!(outcome.analysis.is_some(), "analysis must be registered");
        assert_eq!(waiter.await.expect("join").expect("list"), 1);
        assert!(lock.try_lock().is_ok(), "the lock is released after start");
    }
}
