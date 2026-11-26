use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::{
    AnalysisRecord, AppSnapshot, ArtifactPreview, EngineKind, RecordKind, RecordRef,
    RepeatableTask, ResourceLimits, ReviewEntry, ReviewStatus, RunRecord, RunRequest,
    SelfCheckReport, SnapshotUsage, TaskAnalysisSpec, TaskRunOutcome, TraceGraph,
};
use ledger_engine::{
    detect, execute as execution, image, selfcheck, snapshot, workspace, EngineError,
};
use ledger_tools::store;
use tauri::{AppHandle, Manager, State};

use crate::error::{AppError, CommandResult};
use crate::{storage, AppConfig, AppState};

#[tauri::command]
pub async fn app_snapshot(state: State<'_, AppState>) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

#[tauri::command]
pub async fn select_engine(
    kind: EngineKind,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let candidate = blocking(move || detect::probe(kind)).await?;
    if !candidate.available {
        return Err(AppError::invalid_input(format!(
            "{} is not available: {}",
            kind.label(),
            candidate.detail
        )));
    }

    let config = update_config(&state, |config| config.engine = Some(kind))?;
    storage::save(&app, &config)?;
    clear_self_check(&state)?;
    storage::clear_self_check(&app)?;
    blocking(move || build_snapshot(config, None)).await
}

#[tauri::command]
pub async fn prepare_environment(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let engine = config
        .engine
        .ok_or_else(|| AppError::invalid_input("select a container engine first"))?;

    let version = blocking(move || detect::engine_version(engine))
        .await?
        .map_err(|error| error.to_string())?;
    let outcome = blocking(move || image::ensure_image(engine))
        .await?
        .map_err(|error| error.to_string())?;
    let report = blocking(move || {
        selfcheck::run_self_check(engine, &version, image::BASE_IMAGE, &outcome.digest)
    })
    .await?;

    storage::save_self_check(&app, &report)?;
    let snapshot_report = report.clone();
    {
        let mut guard = state
            .self_check
            .lock()
            .map_err(|_| String::from("state lock poisoned"))?;
        *guard = Some(report);
    }

    blocking(move || build_snapshot(config, Some(snapshot_report))).await
}

#[tauri::command]
pub async fn set_workspace(
    workspace: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let root = Path::new(&workspace);
    if !root.is_dir() {
        return Err(AppError::invalid_input(format!(
            "workspace `{workspace}` is not a directory"
        )));
    }
    let cleanup_root = root.to_path_buf();

    let config = update_config(&state, |config| {
        config.projects.retain(|path| path != &workspace);
        config.projects.insert(0, workspace.clone());
        config.workspace = Some(workspace);
    })?;
    storage::save(&app, &config)?;
    let _ = blocking(move || ledger_tools::dataset::cleanup_stale_staging(&cleanup_root)).await;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

#[tauri::command]
pub async fn create_project(
    workspace: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let root = expand_home(&workspace);
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err(AppError::invalid_input(format!(
            "could not create workspace `{workspace}`"
        )));
    }
    let workspace = root.to_string_lossy().into_owned();

    let config = update_config(&state, |config| {
        config.projects.retain(|path| path != &workspace);
        config.projects.insert(0, workspace.clone());
        config.workspace = Some(workspace);
    })?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

/// Resolves a leading `~` against the current user's home directory.
fn expand_home(path: &str) -> PathBuf {
    let rest = match path {
        "~" => Some(""),
        _ => path.strip_prefix("~/"),
    };
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (rest, home) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[tauri::command]
pub async fn clear_workspace(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = update_config(&state, |config| config.workspace = None)?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

#[tauri::command]
pub async fn remove_project(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = update_config(&state, |config| {
        config.projects.retain(|item| item != &path);
        if config.workspace.as_deref() == Some(path.as_str()) {
            config.workspace = None;
        }
    })?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

#[tauri::command]
pub async fn import_workspace_file(
    source: String,
    state: State<'_, AppState>,
) -> CommandResult<String> {
    let workspace = crate::workspace::resolve(&state)?;
    let source = PathBuf::from(source);
    blocking(move || store::import_file(&workspace, &source))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn workspace_data_files(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_core::WorkspaceDataFile>> {
    let workspace = crate::workspace::resolve(&state)?;
    let files = blocking(move || store::list_data_files(&workspace)).await?;
    files.map_err(AppError::from)
}

#[tauri::command]
pub async fn run_command(
    request: RunRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<RunRecord> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    execute_in_workspace(&app, &config, self_check.as_ref(), request).await
}

/// Re-runs a saved task through the engine, producing a fresh run record.
#[tauri::command]
pub async fn run_task(
    id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<TaskRunOutcome> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    let workspace = config
        .workspace
        .clone()
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    let task = {
        let root = Path::new(&workspace);
        ledger_tools::tasks::load(root)
            .map_err(|error| error.to_string())?
            .tasks
            .into_iter()
            .find(|task| task.id == id)
            .ok_or_else(|| AppError::not_found("task not found"))?
    };
    let request = RunRequest {
        workspace: workspace.clone(),
        command: task.command.clone(),
        network: task.network,
        limits: ResourceLimits::default(),
        task_id: Some(id),
    };
    let record = execute_in_workspace(&app, &config, self_check.as_ref(), request).await?;

    // Tasks declaring an analysis flow register a result from the run's
    // workspace-relative outputs (ADR-016). A registration failure must not
    // hide the run itself from the user, so it is reported beside the record.
    let mut analysis = None;
    if task.analysis.is_some() {
        let workspace_lock = state.workspace_lock.clone();
        let _workspace = workspace_lock.lock().await;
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
            retry_of: None,
        };
        match ledger_tools::analysis::register_from_run(
            Path::new(&workspace),
            &task,
            context,
            &params,
        ) {
            Ok(attempt) => analysis = Some(attempt),
            Err(error) => eprintln!(
                "analysis registration failed for run {}: {error}",
                record.id
            ),
        }
    }

    Ok(TaskRunOutcome {
        run: record,
        analysis,
    })
}

/// Re-runs the task that produced an analysis, linking the new record to it
/// through `retryOf` (ADR-016 decision two).
#[tauri::command]
pub async fn retry_analysis(
    analysis_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<TaskRunOutcome> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    let workspace = config
        .workspace
        .clone()
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    let root = Path::new(&workspace);

    let analysis = ledger_tools::analysis::load(root, &analysis_id)
        .map_err(|error| AppError::not_found(error.to_string()))?;
    let run_id = analysis
        .run_id
        .clone()
        .ok_or_else(|| AppError::invalid_input("this analysis is not linked to a run"))?;
    let run = execution::find_run(root, &run_id).map_err(|error| error.to_string())?;
    let task_id = run
        .task_id
        .clone()
        .ok_or_else(|| AppError::invalid_input("this analysis was not produced by a saved task"))?;
    let task = ledger_tools::tasks::load(root)
        .map_err(|error| error.to_string())?
        .tasks
        .into_iter()
        .find(|task| task.id == task_id)
        .ok_or_else(|| AppError::not_found("the task that produced this analysis is gone"))?;
    if task.analysis.is_none() {
        return Err(AppError::invalid_input(
            "the task no longer declares an analysis flow",
        ));
    }

    let request = RunRequest {
        workspace: workspace.clone(),
        command: task.command.clone(),
        network: task.network,
        limits: ResourceLimits::default(),
        task_id: Some(task_id),
    };
    let record = execute_in_workspace(&app, &config, self_check.as_ref(), request).await?;

    let workspace_lock = state.workspace_lock.clone();
    let _workspace = workspace_lock.lock().await;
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
        retry_of: Some(RecordRef {
            kind: RecordKind::Analysis,
            id: analysis_id,
        }),
    };
    let analysis = match ledger_tools::analysis::register_from_run(root, &task, context, &params) {
        Ok(attempt) => Some(attempt),
        Err(error) => {
            eprintln!(
                "analysis retry registration failed for run {}: {error}",
                record.id
            );
            None
        }
    };

    Ok(TaskRunOutcome {
        run: record,
        analysis,
    })
}

/// Shared by the manual run command and `container.run` in the conversation.
pub(crate) async fn execute_in_workspace(
    app: &AppHandle,
    config: &AppConfig,
    self_check: Option<&SelfCheckReport>,
    request: RunRequest,
) -> CommandResult<RunRecord> {
    let engine = config
        .engine
        .ok_or_else(|| AppError::invalid_input("select a container engine first"))?;

    let outcome = blocking(move || image::ensure_image(engine))
        .await?
        .map_err(|error| error.to_string())?;
    // The conversation captures the self-check when a turn starts; a check
    // that finishes while the model is still thinking must still count, so
    // also consult the persisted report at execution time.
    let persisted = storage::load_self_check(app);
    let covered = [self_check, persisted.as_ref()]
        .into_iter()
        .flatten()
        .any(|report| report_covers(report, engine, &outcome.digest));
    if !covered {
        return Err(AppError::invalid_input(
            "environment check has not passed; prepare the environment first",
        ));
    }

    // Runs mutate the workspace while snapshots and scans read it; keep one
    // workspace-mutating operation at a time (ADR-004).
    let workspace_lock = app.state::<AppState>().workspace_lock.clone();
    let _workspace = workspace_lock.lock().await;

    let deps_root = deps_cache_dir(app)?;
    blocking(move || {
        let version = detect::engine_version(engine)?;
        execution::execute(
            engine,
            &version,
            image::BASE_IMAGE,
            &outcome.digest,
            &deps_root,
            &request,
        )
    })
    .await?
    .map_err(|error| AppError::from(error.to_string()))
}

/// Prepared environments live in the application cache, not in the workspace.
fn deps_cache_dir(app: &AppHandle) -> CommandResult<PathBuf> {
    let directory = app
        .path()
        .app_cache_dir()
        .map_err(|error| error.to_string())?
        .join("deps");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    Ok(directory)
}

/// Bounded preview of one artifact inside the session workspace.
#[tauri::command]
pub async fn read_artifact(
    path: String,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let workspace = crate::workspace::resolve(&state)?;
    blocking(move || {
        ledger_tools::preview::read_internal(Path::new(&workspace), &path)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Read-only provenance graph derived from recorded calls and runs (ADR-005).
#[tauri::command]
pub async fn trace_graph(state: State<'_, AppState>) -> CommandResult<TraceGraph> {
    let config = read_config(&state)?;
    let workspace = config
        .workspace
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    blocking(move || {
        let root = Path::new(&workspace);
        let runs = execution::list_runs(root, 20).map_err(|error| error.to_string())?;
        let calls =
            ledger_tools::audit::load_tool_calls(root).map_err(|error| error.to_string())?;
        let analyses = ledger_tools::analysis::list(root).map_err(|error| error.to_string())?;
        Ok::<_, AppError>(ledger_tools::graph::build(&calls, &runs, &analyses))
    })
    .await?
    .map_err(AppError::from)
}

/// Repeatable tasks stored in the workspace.
#[tauri::command]
pub async fn list_tasks(state: State<'_, AppState>) -> CommandResult<Vec<RepeatableTask>> {
    let workspace = crate::workspace::resolve(&state)?;
    blocking(move || {
        ledger_tools::tasks::load(Path::new(&workspace))
            .map(|file| file.tasks)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Lists analysis result records newest first (ADR-016).
#[tauri::command]
pub async fn list_analyses(state: State<'_, AppState>) -> CommandResult<Vec<AnalysisRecord>> {
    let workspace = crate::workspace::resolve(&state)?;
    blocking(move || {
        ledger_tools::analysis::list(Path::new(&workspace)).map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Bounded preview of one analysis result, optionally filtered by review state
/// (ADR-016 decision four).
#[tauri::command]
pub async fn preview_analysis(
    analysis_id: String,
    status: Option<ReviewStatus>,
    limit: Option<usize>,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let workspace = crate::workspace::resolve(&state)?;
    blocking(move || {
        ledger_tools::analysis::preview(Path::new(&workspace), &analysis_id, status, limit)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Applies one review action to a set of result rows (ADR-016 decision four).
#[tauri::command]
pub async fn review_analysis_rows(
    analysis_id: String,
    row_ids: Vec<String>,
    action: ReviewStatus,
    note: Option<String>,
    state: State<'_, AppState>,
) -> CommandResult<AnalysisRecord> {
    let workspace = crate::workspace::resolve(&state)?;
    let workspace_lock = state.workspace_lock.clone();
    let _workspace = workspace_lock.lock().await;
    blocking(move || {
        ledger_tools::analysis::set_review_status(
            Path::new(&workspace),
            &analysis_id,
            &row_ids,
            action,
            note.as_deref(),
        )
        .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Audit log of review actions on one analysis, oldest first.
#[tauri::command]
pub async fn list_review_entries(
    analysis_id: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<ReviewEntry>> {
    let workspace = crate::workspace::resolve(&state)?;
    blocking(move || {
        ledger_tools::analysis::review_entries(Path::new(&workspace), &analysis_id)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Freezes a successful run into a repeatable task.
#[tauri::command]
pub async fn save_task(
    run_id: String,
    name: String,
    analysis: Option<TaskAnalysisSpec>,
    state: State<'_, AppState>,
) -> CommandResult<Vec<RepeatableTask>> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::invalid_input("task name must not be empty"));
    }
    let config = read_config(&state)?;
    let workspace = config
        .workspace
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    let workspace_lock = state.workspace_lock.clone();
    let _workspace = workspace_lock.lock().await;
    if let Some(spec) = &analysis {
        ledger_tools::analysis::validate_spec(Path::new(&workspace), spec)
            .map_err(AppError::invalid_input)?;
    }
    blocking(move || {
        let root = Path::new(&workspace);
        let record = execution::find_run(root, &run_id)
            .map_err(|error| AppError::from(error.to_string()))?;
        if record.exit_code != Some(0) || record.timed_out {
            return Err(AppError::invalid_input(
                "only successful runs can be saved as a task",
            ));
        }
        if record
            .verification
            .as_ref()
            .is_some_and(|check| check.applicable && !check.passed)
        {
            return Err(AppError::invalid_input(
                "this run failed its checks and cannot be trusted",
            ));
        }
        let task = RepeatableTask {
            id: ledger_tools::store::new_id(),
            name,
            command: record.command,
            network: record.network,
            origin_run_id: run_id,
            created_at: ledger_tools::store::now(),
            analysis,
        };
        // Saving a reviewable flow registers the origin run right away, so the
        // result the user just previewed is what gets reviewed (ADR-016).
        let tasks = ledger_tools::tasks::add(root, task.clone())
            .map_err(|error| AppError::from(error.to_string()))?;
        if let Some(spec) = task.analysis.as_ref() {
            let params = ledger_tools::analysis::params_from_spec(spec);
            let context = ledger_tools::analysis::RunContext {
                id: &record.id,
                started_at: &record.started_at,
                finished_at: &record.finished_at,
                exit_code: record.exit_code,
                timed_out: record.timed_out,
                retry_of: None,
            };
            if let Err(error) =
                ledger_tools::analysis::register_from_run(root, &task, context, &params)
            {
                eprintln!(
                    "analysis registration failed for run {}: {error}",
                    record.id
                );
            }
        }
        Ok(tasks)
    })
    .await?
}

#[tauri::command]
pub async fn delete_task(
    id: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<RepeatableTask>> {
    let config = read_config(&state)?;
    let workspace = config
        .workspace
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    blocking(move || {
        ledger_tools::tasks::remove(Path::new(&workspace), &id).map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Rolls the workspace back to the snapshot taken before the given run.
///
/// Restoring never needs the self-check: it only touches the workspace.
#[tauri::command]
pub async fn restore_snapshot(
    run_id: String,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let workspace = config
        .workspace
        .clone()
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;

    let workspace_lock = state.workspace_lock.clone();
    let _workspace = workspace_lock.lock().await;

    blocking(move || {
        let root = Path::new(&workspace);
        let record = execution::find_run(root, &run_id)?;
        let info = record.snapshot.ok_or_else(|| {
            EngineError::InvalidSnapshot(format!("run `{run_id}` has no snapshot"))
        })?;
        snapshot::restore(root, &info)
    })
    .await?
    .map_err(|error| error.to_string())?;

    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config, self_check)).await
}

/// Disk usage of the workspace snapshots kept under `.ledger/snapshots`.
#[tauri::command]
pub async fn snapshot_usage(state: State<'_, AppState>) -> CommandResult<SnapshotUsage> {
    let config = read_config(&state)?;
    let Some(workspace) = config.workspace else {
        return Ok(SnapshotUsage { count: 0, bytes: 0 });
    };
    blocking(move || {
        snapshot::usage(Path::new(&workspace)).map_err(|error| AppError::from(error.to_string()))
    })
    .await?
}

/// A stored self-check only covers the engine and image it was run against.
fn report_covers(report: &SelfCheckReport, engine: EngineKind, digest: &str) -> bool {
    report.passed
        && report.engine == engine
        && report.image == image::BASE_IMAGE
        && report.image_digest == digest
}

fn build_snapshot(config: AppConfig, self_check: Option<SelfCheckReport>) -> AppSnapshot {
    let engines = detect::detect_engines();
    let image_ready = config.engine.map(image::image_exists).unwrap_or(false);
    let image_digest = if image_ready {
        config
            .engine
            .and_then(|engine| image::image_digest(engine).ok())
    } else {
        None
    };
    let self_check = match (config.engine, image_digest.as_deref()) {
        (Some(engine), Some(digest)) => {
            self_check.filter(|report| report_covers(report, engine, digest))
        }
        _ => None,
    };

    let workspace_summary = config.workspace.as_deref().and_then(|path| {
        let root = Path::new(path);
        if root.is_dir() {
            workspace::summarize(root).ok()
        } else {
            None
        }
    });

    let runs = config
        .workspace
        .as_deref()
        .map(|path| execution::list_runs(Path::new(path), 10).unwrap_or_default())
        .unwrap_or_default();

    AppSnapshot {
        engines,
        selected_engine: config.engine,
        base_image: String::from(image::BASE_IMAGE),
        image_ready,
        image_digest,
        self_check,
        workspace: config.workspace,
        projects: config.projects,
        workspace_summary,
        limits: config.limits,
        runs,
    }
}

fn read_config(state: &State<'_, AppState>) -> CommandResult<AppConfig> {
    state
        .config
        .lock()
        .map(|config| config.clone())
        .map_err(|_| AppError::internal("state lock poisoned"))
}

fn update_config(
    state: &State<'_, AppState>,
    update: impl FnOnce(&mut AppConfig),
) -> CommandResult<AppConfig> {
    let mut guard = state
        .config
        .lock()
        .map_err(|_| AppError::internal("state lock poisoned"))?;
    update(&mut guard);
    Ok(guard.clone())
}

fn read_self_check(state: &State<'_, AppState>) -> CommandResult<Option<SelfCheckReport>> {
    state
        .self_check
        .lock()
        .map(|report| report.clone())
        .map_err(|_| AppError::internal("state lock poisoned"))
}

fn clear_self_check(state: &State<'_, AppState>) -> CommandResult<()> {
    let mut guard = state
        .self_check
        .lock()
        .map_err(|_| AppError::internal("state lock poisoned"))?;
    *guard = None;
    Ok(())
}

pub(crate) async fn blocking<T, F>(task: F) -> CommandResult<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::new("command_failed", error.to_string(), true))
}

#[cfg(test)]
mod tests {
    use super::*;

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
