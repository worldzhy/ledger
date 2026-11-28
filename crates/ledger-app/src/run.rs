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

/// What a start request asks to run.
pub enum RunTrigger<'a> {
    /// A saved task, by id.
    Task(&'a str),
    /// Retry of the task that produced an analysis, by analysis id.
    AnalysisRetry(&'a str),
}

/// Application service for project runs.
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

    /// Runs a saved task, or retries the task behind an analysis.
    ///
    /// A retry is the same call carrying the previous analysis in `retryOf`
    /// (ADR-016 decision two, ADR-018 decision three).
    pub async fn start(&self, trigger: RunTrigger<'_>) -> Result<TaskRunOutcome, Error> {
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
        };
        let prepared = self.execution.prepare().await?;

        // Registration reads workspace files named by the task. Hold the same
        // lock across execution and registration so no other workspace mutation
        // can replace them in between.
        let _project_dir = self.lock.lock().await;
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
}

async fn resolve(
    project_dir: PathBuf,
    trigger: RunTrigger<'_>,
) -> Result<(RepeatableTask, Option<RecordRef>), Error> {
    match trigger {
        RunTrigger::Task(id) => {
            let id = id.to_string();
            let task = blocking(move || load_task(&project_dir, &id)).await??;
            Ok((task, None))
        }
        RunTrigger::AnalysisRetry(id) => {
            let id = id.to_string();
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
    let analysis = ledger_workspace::analysis::load(project_dir, analysis_id)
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
            write_back: None,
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
                write_back_plan: None,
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
            tokio::spawn(async move { service.start(RunTrigger::Task("task-1")).await })
        };
        // `run` only starts once the gate holds the lock, so the waiter queued
        // below can only acquire it after `start` has released it.
        running.notified().await;
        let waiter = {
            let lock = lock.clone();
            let project_dir = project_dir.clone();
            tokio::spawn(async move {
                let _guard = lock.lock().await;
                ledger_workspace::analysis::list(&project_dir).map(|records| records.len())
            })
        };

        let outcome = started.await.expect("join").expect("start");
        assert!(outcome.analysis.is_some(), "analysis must be registered");
        assert_eq!(waiter.await.expect("join").expect("list"), 1);
        assert!(lock.try_lock().is_ok(), "the lock is released after start");
    }
}
