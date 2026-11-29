use std::fs;
use std::path::{Path, PathBuf};

use ledger_agent_runtime::{detect, execute as execution, image, selfcheck};
use ledger_app::{
    build_snapshot, cleanup_stale_staging, PreparedStart, ProjectService, RunEnvironment, RunService,
    RunTrigger, SnapshotRequest,
};
use ledger_error_codes::ErrorCode;
use ledger_types::{
    AnalysisRecord, AppSnapshot, ArtifactPreview, EngineKind, LanguagePreference, RepeatableTask,
    ReviewEntry, ReviewStatus, SelfCheckReport, SnapshotUsage, TaskAnalysisSpec, TaskRunOutcome,
    TraceGraph,
};
use ledger_workspace::store;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::{AppError, CommandResult};
use crate::{storage, AppConfig, AppState};

#[tauri::command]
#[specta::specta]
pub async fn app_snapshot(state: State<'_, AppState>) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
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
    blocking(move || build_snapshot(config.into(), None)).await
}

#[tauri::command]
#[specta::specta]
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

    blocking(move || build_snapshot(config.into(), Some(snapshot_report))).await
}

#[tauri::command]
#[specta::specta]
pub async fn open_project(
    project_dir: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let root = Path::new(&project_dir);
    if !root.is_dir() {
        return Err(AppError::invalid_input(format!(
            "project directory `{project_dir}` is not a directory"
        )));
    }
    ensure_no_active_turn(&state)?;
    let cleanup_root = root.to_path_buf();

    let config = update_config(&state, |config| {
        config.projects.retain(|path| path != &project_dir);
        config.projects.insert(0, project_dir.clone());
        config.project_dir = Some(project_dir);
    })?;
    storage::save(&app, &config)?;
    let _ = cleanup_stale_staging(cleanup_root).await;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
pub async fn create_project(
    project_dir: String,
    example: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let root = expand_home(&project_dir);
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err(AppError::invalid_input(format!(
            "could not create project directory `{project_dir}`"
        )));
    }
    if let Some(example_id) = example.as_deref() {
        crate::example_project::scaffold(example_id, &root)?;
    }
    initialize_project_skeleton(&root)?;
    let project_dir = root.to_string_lossy().into_owned();
    ensure_no_active_turn(&state)?;

    let config = update_config(&state, |config| {
        config.projects.retain(|path| path != &project_dir);
        config.projects.insert(0, project_dir.clone());
        config.project_dir = Some(project_dir);
    })?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

/// A turn reads and writes the active workspace; switching projects under it
/// would leave the transcript pointing at files the turn is still using.
fn ensure_no_active_turn(state: &State<'_, AppState>) -> CommandResult<()> {
    if state.turn_locks.any_active() {
        return Err(AppError::new(
            ErrorCode::ReadBusy,
            "a conversation turn is still running; wait for it to finish before switching projects",
        ));
    }
    Ok(())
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

/// Writes the baseline skeleton every new project needs, so the first
/// snapshot read of `policy.json` does not surface an io error on a
/// freshly created empty directory.
fn initialize_project_skeleton(project_dir: &Path) -> CommandResult<()> {
    let ledger_dir = ledger_settings::ledger_dir(project_dir);
    fs::create_dir_all(&ledger_dir).map_err(|error| error.to_string())?;
    let policy_path = ledger_dir.join("policy.json");
    if !policy_path.exists() {
        let default = ledger_types::ProjectPolicy::default();
        let text = serde_json::to_string_pretty(&default).map_err(|error| error.to_string())?;
        fs::write(&policy_path, text).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn clear_project(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = update_config(&state, |config| config.project_dir = None)?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
pub async fn remove_project(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = update_config(&state, |config| {
        config.projects.retain(|item| item != &path);
        if config.project_dir.as_deref() == Some(path.as_str()) {
            config.project_dir = None;
        }
    })?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
pub async fn import_project_file(
    source: String,
    state: State<'_, AppState>,
) -> CommandResult<String> {
    let project_dir = crate::project::resolve(&state)?;
    let source = PathBuf::from(source);
    blocking(move || store::import_file(&project_dir, &source))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn list_project_files(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_types::ProjectFile>> {
    let project_dir = crate::project::resolve(&state)?;
    let files = blocking(move || store::list_project_files(&project_dir)).await?;
    files.map_err(AppError::from)
}

/// Re-runs a saved task through the engine, producing a fresh run record.
/// Event payload pushed when an asynchronously started run finishes, so the
/// frontend can correlate completion with the id handed back at trigger time.
#[derive(Clone, serde::Serialize)]
struct RunFinished {
    run_id: String,
    ok: bool,
    message: Option<String>,
}

/// Triggers a saved task run in the background and returns immediately with
/// the pre-generated run id. All startup preconditions (workspace selected,
/// task resolves, engine ready, lock free) are verified synchronously before
/// the spawn, so startup failures reach the caller as a normal command error
/// instead of a phantom runId; runtime outcome is delivered on `run://finished`.
#[tauri::command]
#[specta::specta]
pub async fn run_task(
    id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<String> {
    let self_check = read_self_check(&state)?;
    let service = run_service(&app, &state, self_check)?;
    let run_id = execution::build_run_id();
    let prepared = service
        .try_prepare_start(RunTrigger::Task(id), Some(run_id.clone()))
        .await
        .map_err(AppError::from)?;
    spawn_run(app, service, prepared, run_id.clone());
    Ok(run_id)
}

/// Re-runs the task that produced an analysis, linking the new record to it
/// through `retryOf` (ADR-016 decision two). Async trigger, same contract as
/// `run_task`.
#[tauri::command]
#[specta::specta]
pub async fn retry_analysis(
    analysis_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<String> {
    let self_check = read_self_check(&state)?;
    let service = run_service(&app, &state, self_check)?;
    let run_id = execution::build_run_id();
    let prepared = service
        .try_prepare_start(RunTrigger::AnalysisRetry(analysis_id), Some(run_id.clone()))
        .await
        .map_err(AppError::from)?;
    spawn_run(app, service, prepared, run_id.clone());
    Ok(run_id)
}

fn spawn_run(app: AppHandle, service: RunService, prepared: PreparedStart, run_id: String) {
    tauri::async_runtime::spawn(async move {
        let outcome = service.execute_prepared(prepared).await;
        let finished = match outcome {
            Ok(result) => RunFinished {
                run_id: result.run.id.clone(),
                ok: true,
                message: result.analysis.and_then(|analysis| analysis.message),
            },
            Err(error) => RunFinished {
                run_id,
                ok: false,
                message: Some(error.to_string()),
            },
        };
        let _ = app.emit("run://finished", finished);
    });
}

/// Assembles the application service for one call from the current state.
pub(crate) fn run_service(
    app: &AppHandle,
    state: &State<'_, AppState>,
    self_check: Option<SelfCheckReport>,
) -> CommandResult<RunService> {
    let config = read_config(state)?;
    Ok(RunService::new(
        config.project_dir.map(PathBuf::from),
        state.project_dir_lock.clone(),
        RunEnvironment {
            engine: config.engine,
            self_check,
            // The conversation captures the self-check when a turn starts; a
            // check that finishes while the model is still thinking must still
            // count, so also consult the persisted report at execution time.
            persisted_self_check: storage::load_self_check(app),
            deps_cache: deps_cache_dir(app)?,
        },
    ))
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
#[specta::specta]
pub async fn read_artifact(
    path: String,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::preview::read_internal(Path::new(&project_dir), &path)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Read-only provenance graph derived from recorded calls and runs (ADR-005).
#[tauri::command]
#[specta::specta]
pub async fn trace_graph(state: State<'_, AppState>) -> CommandResult<TraceGraph> {
    let config = read_config(&state)?;
    let project_dir = config
        .project_dir
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    blocking(move || {
        let root = Path::new(&project_dir);
        let runs = execution::list_runs(root, 20).map_err(|error| error.to_string())?;
        let calls =
            ledger_agent_tools::audit::load_tool_calls(root).map_err(|error| error.to_string())?;
        let analyses = ledger_workspace::analysis::list_blocking(root).map_err(|error| error.to_string())?;
        Ok::<_, AppError>(ledger_workspace::workbench::graph::build(
            &calls, &runs, &analyses,
        ))
    })
    .await?
}

/// Repeatable tasks stored in the workspace.
#[tauri::command]
#[specta::specta]
pub async fn list_tasks(state: State<'_, AppState>) -> CommandResult<Vec<RepeatableTask>> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::workbench::tasks::load(Path::new(&project_dir))
            .map(|file| file.tasks)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Lists analysis result records newest first (ADR-016).
#[tauri::command]
#[specta::specta]
pub async fn list_analyses(state: State<'_, AppState>) -> CommandResult<Vec<AnalysisRecord>> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::analysis::list_blocking(Path::new(&project_dir))
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Bounded preview of one analysis result, optionally filtered by review state
/// (ADR-016 decision four).
#[tauri::command]
#[specta::specta]
pub async fn preview_analysis(
    analysis_id: String,
    status: Option<ReviewStatus>,
    limit: Option<usize>,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::analysis::preview(Path::new(&project_dir), &analysis_id, status, limit)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Applies one review action to a set of result rows (ADR-016 decision four).
#[tauri::command]
#[specta::specta]
pub async fn review_analysis_rows(
    analysis_id: String,
    row_ids: Vec<String>,
    action: ReviewStatus,
    note: Option<String>,
    state: State<'_, AppState>,
) -> CommandResult<AnalysisRecord> {
    let project_dir = crate::project::resolve(&state)?;
    let project_dir_lock = state.project_dir_lock.clone();
    let _project_dir = project_dir_lock.lock().await;
    blocking(move || {
        ledger_workspace::analysis::set_review_status(
            Path::new(&project_dir),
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
#[specta::specta]
pub async fn list_review_entries(
    analysis_id: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<ReviewEntry>> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::analysis::review_entries(Path::new(&project_dir), &analysis_id)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Freezes a successful run into a repeatable task.
#[tauri::command]
#[specta::specta]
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
    let project_dir = config
        .project_dir
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    let project_dir_lock = state.project_dir_lock.clone();
    let _project_dir = project_dir_lock.lock().await;
    blocking(move || {
        ledger_workspace::workbench::tasks::create_from_run(
            Path::new(&project_dir),
            &run_id,
            &name,
            analysis,
        )
        .map(|(_, tasks)| tasks)
        .map_err(|error| AppError::from(error.to_string()))
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn delete_task(
    id: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<RepeatableTask>> {
    let config = read_config(&state)?;
    let project_dir = config
        .project_dir
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    blocking(move || {
        ledger_workspace::workbench::tasks::remove(Path::new(&project_dir), &id)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Rolls the workspace back to the snapshot taken before the given run.
///
/// Restoring never needs the self-check: it only touches the workspace.
#[tauri::command]
#[specta::specta]
pub async fn restore_snapshot(
    run_id: String,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    ProjectService::new(
        config.project_dir.as_deref().map(PathBuf::from),
        state.project_dir_lock.clone(),
    )
    .restore_snapshot(&run_id)
    .await?;

    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

/// Disk usage of the workspace snapshots kept under `.ledger/snapshots`.
#[tauri::command]
#[specta::specta]
pub async fn snapshot_usage(state: State<'_, AppState>) -> CommandResult<SnapshotUsage> {
    let config = read_config(&state)?;
    ProjectService::new(
        config.project_dir.as_deref().map(PathBuf::from),
        state.project_dir_lock.clone(),
    )
    .snapshot_usage()
    .await
    .map_err(AppError::from)
}

impl From<AppConfig> for SnapshotRequest {
    fn from(config: AppConfig) -> Self {
        let language = config.language;
        let locale = crate::resolve_locale(language);
        Self {
            engine: config.engine,
            project_dir: config.project_dir,
            projects: config.projects,
            limits: config.limits,
            language,
            locale,
        }
    }
}

#[tauri::command]
#[specta::specta]
pub async fn set_language(
    preference: LanguagePreference,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = update_config(&state, |config| config.language = preference)?;
    storage::save(&app, &config)?;

    // Re-resolve the effective locale immediately so the interface and the
    // next model reply switch together (ADR-017 decision three).
    {
        let mut guard = state
            .locale
            .lock()
            .map_err(|_| AppError::internal("state lock poisoned"))?;
        *guard = crate::resolve_locale(preference);
    }

    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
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
        .map_err(|error| AppError::internal(error.to_string()))
}
