use std::fs;
use std::path::{Path, PathBuf};

use ledger_agent_runtime::run_gate::ContainerExecution;
use ledger_agent_runtime::snapshot_lifecycle::{
    build_snapshot, cleanup_stale_staging as cleanup_stale,
    restore_snapshot as restore_snapshot_fn, snapshot_usage as snapshot_usage_fn, SnapshotRequest,
};
use ledger_agent_runtime::{detect, image, selfcheck};
use ledger_error_codes::ErrorCode;
use ledger_types::{
    AppSnapshot, ArtifactPreview, EngineKind, EntryAction, LanguagePreference, ReviewEntry,
    SelfCheckReport, SnapshotUsage, TraceGraph, TransformRecord,
};
use ledger_workspace::store;
use tauri::{AppHandle, Manager, State};

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::{storage, AppConfig, AppState};

#[tauri::command]
#[specta::specta]
pub async fn app_get_snapshot(state: State<'_, AppState>) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
pub async fn app_select_engine(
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
pub async fn app_prepare_environment(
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
pub async fn app_open_project(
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
    let settle_root = root.to_path_buf();

    let config = update_config(&state, |config| {
        config.projects.retain(|path| path != &project_dir);
        config.projects.insert(0, project_dir.clone());
        config.project_dir = Some(project_dir);
    })?;
    storage::save(&app, &config)?;
    let _ = cleanup_stale(cleanup_root).await;
    // Opening a project is the first moment its runs become visible, so settle
    // any row a dead process left `running` before the snapshot is built.
    let _ =
        blocking(move || ledger_workspace::workbench::settle_interrupted_runs(&settle_root)).await;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

#[tauri::command]
#[specta::specta]
pub async fn project_create(
    project_dir: String,
    example: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let requested_root = expand_home(&project_dir);
    let root = if example.is_some() {
        crate::example_project::next_available_target(&requested_root)?
    } else {
        requested_root
    };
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

/// Writes the baseline `.ledger/` skeleton every new project needs, so the
/// first snapshot read of `policy.json` does not surface an io error on a
/// freshly created empty directory.
fn initialize_project_skeleton(project_dir: &Path) -> CommandResult<()> {
    let ledger_dir = project_dir.join(".ledger");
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
pub async fn app_clear_project(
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
pub async fn app_remove_project(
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
pub async fn project_import_file(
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
pub async fn project_list_files(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_types::ProjectFile>> {
    let project_dir = crate::project::resolve(&state)?;
    let files = blocking(move || store::list_project_files(&project_dir)).await?;
    files.map_err(AppError::from)
}

/// Assembles the container execution for one call from the current state.
///
/// Used by the conversation's `compute.run` tool bridge ([crate::runner])
/// to reach the run gate through the standard prepare → lock → execute path.
/// The caller is responsible for acquiring the workspace lock before running.
pub(crate) fn run_execution(
    app: &AppHandle,
    state: &State<'_, AppState>,
    self_check: Option<SelfCheckReport>,
) -> CommandResult<ContainerExecution> {
    let config = read_config(state)?;
    Ok(ContainerExecution {
        engine: config.engine,
        self_check,
        // The conversation captures the self-check when a turn starts; a
        // check that finishes while the model is still thinking must still
        // count, so also consult the persisted report at execution time.
        persisted_self_check: storage::load_self_check(app),
        deps_cache: deps_cache_dir(app)?,
    })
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
pub async fn project_read_artifact(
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

/// Read-only declared lineage for one task run (ADR-005, ADR-016).
#[tauri::command]
#[specta::specta]
pub async fn task_run_get_trace_graph(
    task_run_id: String,
    state: State<'_, AppState>,
) -> CommandResult<TraceGraph> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        let transforms = ledger_workspace::transform::list(Path::new(&project_dir))
            .map_err(|error| error.to_string())?;
        Ok::<_, AppError>(ledger_workspace::workbench::graph::for_task_run(
            &task_run_id,
            &transforms,
        ))
    })
    .await?
}

/// Lists transform result records newest first (ADR-016).
#[tauri::command]
#[specta::specta]
pub async fn transform_list(state: State<'_, AppState>) -> CommandResult<Vec<TransformRecord>> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::transform::list(Path::new(&project_dir))
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Bounded preview of one transform result, optionally filtered by review state
/// (ADR-040).
#[tauri::command]
#[specta::specta]
pub async fn transform_preview(
    transform_id: String,
    status: Option<String>,
    limit: Option<usize>,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::transform::preview(Path::new(&project_dir), &transform_id, status, limit)
            .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Applies one entry action to a set of result rows (ADR-040 decision three).
#[tauri::command]
#[specta::specta]
pub async fn transform_review_rows(
    transform_id: String,
    row_ids: Vec<String>,
    action: EntryAction,
    note: Option<String>,
    state: State<'_, AppState>,
) -> CommandResult<TransformRecord> {
    let project_dir = crate::project::resolve(&state)?;
    let project_dir_lock = state.project_dir_lock.clone();
    let _project_dir = project_dir_lock.lock().await;
    blocking(move || {
        ledger_workspace::transform::apply_entry_action(
            Path::new(&project_dir),
            &transform_id,
            &row_ids,
            action,
            note.as_deref(),
        )
        .map_err(|error| error.to_string())
    })
    .await?
    .map_err(AppError::from)
}

/// Audit log of review actions on one transform, oldest first.
#[tauri::command]
#[specta::specta]
pub async fn transform_list_review_entries(
    transform_id: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<ReviewEntry>> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::transform::review_entries(Path::new(&project_dir), &transform_id)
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
pub async fn snapshot_restore(
    run_id: String,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let config = read_config(&state)?;
    let project_dir = config
        .project_dir
        .as_deref()
        .ok_or_else(|| AppError::invalid_input("select a workspace first"))?;
    let _lock = state.project_dir_lock.lock().await;
    restore_snapshot_fn(Path::new(project_dir), &run_id).await?;

    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

/// Disk usage of the workspace snapshots kept under `.ledger/snapshots`.
#[tauri::command]
#[specta::specta]
pub async fn snapshot_get_usage(state: State<'_, AppState>) -> CommandResult<SnapshotUsage> {
    let config = read_config(&state)?;
    Ok(snapshot_usage_fn(config.project_dir.as_deref().map(PathBuf::from)).await?)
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
pub async fn app_set_language(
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

/// Specta-visible DTO for one task row. The DB row lives in ledger-db (no
/// specta derive there); mirror its shape so the command surface stays typed
/// for the frontend (same pattern as `TaskRunDto` in `data.rs`).
///
/// `provenance` is carried as a raw JSON string — specta rc.28 does not
/// implement `Type` for `serde_json::Value`, and the frontend only needs to
/// forward the spec opaquely into conversation payloads.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskDto {
    pub task_id: String,
    pub name: String,
    pub command: String,
    pub network: String,
    pub origin_run_id: String,
    pub provenance: Option<String>,
    pub description: String,
    pub description_revision: i64,
    pub dag_description_revision: Option<i64>,
    pub status: String,
    pub pinned: bool,
    pub created_at: String,
}

impl From<ledger_db::TaskRow> for TaskDto {
    fn from(row: ledger_db::TaskRow) -> Self {
        Self {
            task_id: row.task_id,
            name: row.name,
            command: row.command,
            network: row.network,
            origin_run_id: row.origin_run_id,
            provenance: row
                .provenance
                .map(|v| serde_json::to_string(&v).unwrap_or_default()),
            description: row.description,
            description_revision: row.description_revision,
            dag_description_revision: row.dag_description_revision,
            status: row.status,
            pinned: row.pinned,
            created_at: row.created_at,
        }
    }
}

/// Creates a new task seed row (status `exploring`). `command` stays an
/// empty placeholder until the user fills it in later; `provenance`
/// records which conversation session and restore template produced it.
#[tauri::command]
#[specta::specta]
pub async fn task_create(
    state: State<'_, AppState>,
    name: String,
    session_id: String,
    template: String,
) -> CommandResult<TaskDto> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            "task name must not be empty",
        )));
    }
    ledger_workspace::task::validate_description(&name).map_err(AppError::from)?;
    let project_dir = project(&state)?;
    let task_id = store::new_id();
    let now = store::now();
    let provenance = serde_json::json!({
        "sessionId": session_id,
        "template": template,
    });
    let row = ledger_db::run_sync(&project_dir, move |pool| {
        let task_id = task_id.clone();
        let name = name.clone();
        let provenance = provenance.clone();
        let now = now.clone();
        Box::pin(async move {
            let row = ledger_db::TaskRow {
                task_id,
                description: name.clone(),
                name,
                command: String::new(),
                network: String::from("disabled"),
                origin_run_id: String::new(),
                provenance: Some(provenance),
                description_revision: 0,
                dag: None,
                dag_description_revision: None,
                status: String::from("exploring"),
                pinned: false,
                created_at: now,
            };
            ledger_db::insert_task(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let task_id = row.task_id.clone();
            ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            "task row missing immediately after insert",
        ))
    })?;
    Ok(row.into())
}

/// Replaces a task's complete Markdown description using optimistic concurrency.
#[tauri::command]
#[specta::specta]
pub async fn task_update_description(
    state: State<'_, AppState>,
    task_id: String,
    description: String,
    expected_description_revision: i64,
) -> CommandResult<TaskDto> {
    let project_dir = project(&state)?;
    let row = blocking(move || {
        ledger_workspace::task::update_description(
            &project_dir,
            &task_id,
            &description,
            expected_description_revision,
        )
    })
    .await??;
    Ok(row.into())
}

/// Confirms the stored DAG for the current description without changing the graph.
#[tauri::command]
#[specta::specta]
pub async fn task_confirm_dag(
    state: State<'_, AppState>,
    task_id: String,
    expected_description_revision: i64,
) -> CommandResult<TaskDto> {
    let project_dir = project(&state)?;
    let row = blocking(move || {
        ledger_workspace::task::confirm_dag(&project_dir, &task_id, expected_description_revision)
    })
    .await??;
    Ok(row.into())
}

/// Lists all task rows oldest-first.
#[tauri::command]
#[specta::specta]
pub async fn task_list(state: State<'_, AppState>) -> CommandResult<Vec<TaskDto>> {
    let project_dir = project(&state)?;
    let rows = ledger_db::run_sync(&project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_tasks(&pool)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(TaskDto::from).collect())
}

/// Moves a task to a new status, enforcing the ADR-028 state machine:
/// `exploring -> deliverable`, `exploring -> archived`,
/// `deliverable -> archived`. Anything else is rejected before the write.
#[tauri::command]
#[specta::specta]
pub async fn task_update_status(
    state: State<'_, AppState>,
    task_id: String,
    target: String,
) -> CommandResult<TaskDto> {
    let project_dir = project(&state)?;
    // Load the current row first so we can validate the transition against
    // its actual status instead of trusting the caller.
    let current = {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            Box::pin(async move {
                ledger_db::get_task(&pool, &task_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` not found"),
            ))
        })?
    };
    if !ledger_db::task_can_transition(&current.status, &target) {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "illegal transition: task `{task_id}` cannot move from `{}` to `{target}`",
                current.status
            ),
        )));
    }
    let project_dir_owned = project_dir.clone();
    let task_id_owned = task_id.clone();
    let row = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        let target = target.clone();
        Box::pin(async move {
            ledger_db::update_task_status(&pool, &task_id, &target)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            "task row missing after status update",
        ))
    })?;
    Ok(row.into())
}

/// Pins or unpins a task without changing its lifecycle status. Archived
/// tasks cannot be pinned; archiving clears the flag in the same write.
#[tauri::command]
#[specta::specta]
pub async fn task_set_pinned(
    state: State<'_, AppState>,
    task_id: String,
    pinned: bool,
) -> CommandResult<TaskDto> {
    let project_dir = project(&state)?;
    let current = {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            Box::pin(async move {
                ledger_db::get_task(&pool, &task_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` not found"),
            ))
        })?
    };
    if pinned && current.status == "archived" {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("archived task `{task_id}` cannot be pinned"),
        )));
    }

    let task_id_owned = task_id.clone();
    let (updated, row) = ledger_db::run_sync(&project_dir, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            let updated = ledger_db::set_task_pinned(&pool, &task_id, pinned)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let row = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok((updated, row))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    if !updated {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task `{task_id}` pin state could not be updated"),
        )));
    }
    let row = row.ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            "task row missing after pin update",
        ))
    })?;
    Ok(row.into())
}

/// Deletes a task row. Errors when the row does not exist.
#[tauri::command]
#[specta::specta]
pub async fn task_delete(state: State<'_, AppState>, task_id: String) -> CommandResult<()> {
    let project_dir = project(&state)?;
    let task_id_for_db = task_id.clone();
    let deleted = ledger_db::run_sync(&project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::delete_task(&pool, &task_id_for_db)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    if !deleted {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task `{task_id}` not found"),
        )));
    }
    Ok(())
}

/// Maps an engine error to the host error vocabulary.
pub(crate) async fn blocking<T, F>(task: F) -> CommandResult<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| AppError::internal(error.to_string()))
}
