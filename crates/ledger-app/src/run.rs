//! Task run orchestration and the run gate (ADR-018 decision three).
//!
//! Everything that must hold before a workspace command reaches the engine
//! lives here: engine selection, image readiness, self-check coverage, the
//! workspace lock and the dependency cache location. The IPC layer only maps
//! parameters onto these calls.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_core::{
    EngineKind, RecordKind, RecordRef, RepeatableTask, ResourceLimits, RunRecord, RunRequest,
    SelfCheckReport, TaskRunOutcome,
};
use ledger_engine::{detect, execute as execution, image};
use tokio::sync::Mutex;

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

/// Application service for workspace runs.
pub struct RunService {
    workspace: Option<PathBuf>,
    lock: Arc<Mutex<()>>,
    engine: Option<EngineKind>,
    self_check: Option<SelfCheckReport>,
    persisted_self_check: Option<SelfCheckReport>,
    deps_cache: PathBuf,
}

/// Host state that must hold before any run reaches the engine.
struct Prepared {
    engine: EngineKind,
    version: String,
    digest: String,
}

impl RunService {
    pub fn new(
        workspace: Option<PathBuf>,
        lock: Arc<Mutex<()>>,
        environment: RunEnvironment,
    ) -> Self {
        Self {
            workspace,
            lock,
            engine: environment.engine,
            self_check: environment.self_check,
            persisted_self_check: environment.persisted_self_check,
            deps_cache: environment.deps_cache,
        }
    }

    /// Runs a command through the gate shared by manual and tool triggers.
    pub async fn execute(&self, request: RunRequest) -> Result<RunRecord, Error> {
        let prepared = self.prepare().await?;
        // Runs mutate the workspace while snapshots and scans read it; keep one
        // workspace-mutating operation at a time (ADR-004).
        let _workspace = self.lock.lock().await;
        self.run(prepared, request).await
    }

    /// Runs a saved task, or retries the task behind an analysis.
    ///
    /// A retry is the same call carrying the previous analysis in `retryOf`
    /// (ADR-016 decision two, ADR-018 decision three).
    pub async fn start(&self, trigger: RunTrigger<'_>) -> Result<TaskRunOutcome, Error> {
        let workspace = self
            .workspace
            .clone()
            .ok_or_else(|| Error::invalid_request("select a workspace first"))?;
        let (task, retry_of) = resolve(workspace.clone(), trigger).await?;

        let request = RunRequest {
            workspace: workspace.to_string_lossy().into_owned(),
            command: task.command.clone(),
            network: task.network,
            limits: ResourceLimits::default(),
            task_id: Some(task.id.clone()),
        };
        let prepared = self.prepare().await?;

        // Registration reads workspace files named by the task. Hold the same
        // lock across execution and registration so no other workspace mutation
        // can replace them in between.
        let _workspace = self.lock.lock().await;
        let record = self.run(prepared, request).await?;

        // Tasks declaring an analysis flow register a result from the run's
        // workspace-relative outputs (ADR-016). A registration failure must not
        // hide the run itself from the user, so it is reported beside the
        // record.
        let analysis = if task.analysis.is_some() {
            register(&workspace, &task, &record, retry_of)
        } else {
            None
        };

        Ok(TaskRunOutcome {
            run: record,
            analysis,
        })
    }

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

    /// Executes one prepared request; the caller holds the workspace lock.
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

async fn resolve(
    workspace: PathBuf,
    trigger: RunTrigger<'_>,
) -> Result<(RepeatableTask, Option<RecordRef>), Error> {
    match trigger {
        RunTrigger::Task(id) => {
            let id = id.to_string();
            let task = blocking(move || load_task(&workspace, &id)).await??;
            Ok((task, None))
        }
        RunTrigger::AnalysisRetry(id) => {
            let id = id.to_string();
            blocking(move || resolve_retry(&workspace, &id)).await?
        }
    }
}

fn load_task(workspace: &Path, id: &str) -> Result<RepeatableTask, Error> {
    ledger_tools::tasks::load(workspace)
        .map_err(|error| Error::internal(error.to_string()))?
        .tasks
        .into_iter()
        .find(|task| task.id == id)
        .ok_or_else(|| Error::not_found("task not found"))
}

fn resolve_retry(
    workspace: &Path,
    analysis_id: &str,
) -> Result<(RepeatableTask, Option<RecordRef>), Error> {
    let analysis = ledger_tools::analysis::load(workspace, analysis_id)
        .map_err(|error| Error::not_found(error.to_string()))?;
    let run_id = analysis
        .run_id
        .clone()
        .ok_or_else(|| Error::invalid_request("this analysis is not linked to a run"))?;
    let run = execution::find_run(workspace, &run_id)?;
    let task_id = run
        .task_id
        .clone()
        .ok_or_else(|| Error::invalid_request("this analysis was not produced by a saved task"))?;
    let task = ledger_tools::tasks::load(workspace)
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
    workspace: &Path,
    task: &RepeatableTask,
    record: &RunRecord,
    retry_of: Option<RecordRef>,
) -> Option<ledger_core::AnalysisAttempt> {
    let params = task
        .analysis
        .as_ref()
        .map(ledger_tools::analysis::params_from_spec)
        .unwrap_or_default();
    let context = ledger_tools::analysis::RunContext {
        id: &record.id,
        started_at: &record.started_at,
        finished_at: &record.finished_at,
        exit_code: record.exit_code,
        timed_out: record.timed_out,
        retry_of,
    };
    match ledger_tools::analysis::register_from_run(workspace, task, context, &params) {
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

async fn blocking<T, F>(task: F) -> Result<T, Error>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|error| Error::internal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::EngineKind;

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
        assert!(!report_covers(&stored, EngineKind::Podman, "sha256:aaa"));
        assert!(!report_covers(&stored, EngineKind::Docker, "sha256:bbb"));

        let failed = report(EngineKind::Docker, "sha256:aaa", false);
        assert!(!report_covers(&failed, EngineKind::Docker, "sha256:aaa"));
    }
}
