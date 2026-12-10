use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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
    project_name: String,
    example: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let current = read_config(&state)?;
    let requested_root = project_target(&current.projects_root, &project_name)?;
    let root = if example.is_some() {
        crate::example_project::next_available_target(&requested_root)?
    } else {
        requested_root
    };
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err(AppError::invalid_input(format!(
            "could not create project directory `{project_name}`"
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

#[tauri::command]
#[specta::specta]
pub async fn app_set_projects_root(
    path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<AppSnapshot> {
    let root = expand_home(&path);
    let metadata = fs::symlink_metadata(&root).map_err(|error| {
        AppError::invalid_input(format!(
            "project root `{}` is not accessible: {error}",
            root.display()
        ))
    })?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(AppError::invalid_input(format!(
            "project root `{}` must be a directory, not a symbolic link",
            root.display()
        )));
    }
    let projects_root = fs::canonicalize(&root)
        .map_err(|error| error.to_string())?
        .to_string_lossy()
        .into_owned();
    let config = update_config(&state, |config| config.projects_root = projects_root)?;
    storage::save(&app, &config)?;
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

fn project_target(projects_root: &str, project_name: &str) -> CommandResult<PathBuf> {
    let name = project_name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name == ".ledger-archive"
        || name.contains('/')
        || name.contains('\\')
        || Path::new(name).is_absolute()
    {
        return Err(AppError::invalid_input(
            "project name must be a single non-empty directory name",
        ));
    }
    Ok(expand_home(projects_root).join(name))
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

/// Initializes the project's only structured-state authority.
fn initialize_project_skeleton(project_dir: &Path) -> CommandResult<()> {
    ledger_db::run_sync(project_dir, |_pool| Box::pin(async { Ok(()) }))
        .map_err(|error| AppError::from(error.to_string()))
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
    ensure_no_active_turn(&state)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    let config = {
        let mut guard = state
            .config
            .lock()
            .map_err(|_| AppError::internal("state lock poisoned"))?;
        archive_configured_project(&mut guard, &path, timestamp, |config| {
            storage::save(&app, config)
        })?;
        guard.clone()
    };
    let self_check = read_self_check(&state)?;
    blocking(move || build_snapshot(config.into(), self_check)).await
}

fn archive_configured_project(
    config: &mut AppConfig,
    path: &str,
    timestamp: u128,
    save: impl FnOnce(&AppConfig) -> Result<(), String>,
) -> CommandResult<PathBuf> {
    if !config.projects.iter().any(|item| item == path) {
        return Err(AppError::not_found(format!(
            "project `{path}` is not registered"
        )));
    }
    let source = Path::new(path);
    let archived = archive_project_directory(source, timestamp)?;
    let original = config.clone();
    config.projects.retain(|item| item != path);
    if config.project_dir.as_deref() == Some(path) {
        config.project_dir = None;
    }
    if let Err(save_error) = save(config) {
        *config = original;
        if let Err(rollback_error) = fs::rename(&archived, source) {
            return Err(AppError::internal(format!(
                "failed to save project removal: {save_error}; also failed to restore `{}` from archive `{}`: {rollback_error}",
                source.display(),
                archived.display()
            )));
        }
        return Err(AppError::internal(format!(
            "failed to save project removal: {save_error}; project directory was restored"
        )));
    }
    Ok(archived)
}

fn archive_project_directory(source: &Path, timestamp: u128) -> CommandResult<PathBuf> {
    let metadata = fs::symlink_metadata(source).map_err(|error| {
        AppError::invalid_input(format!(
            "project directory `{}` is not accessible: {error}",
            source.display()
        ))
    })?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(AppError::invalid_input(format!(
            "project path `{}` must be a directory, not a symbolic link",
            source.display()
        )));
    }
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::invalid_input("project path must name a directory"))?;
    let parent = source
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| AppError::invalid_input("project path must have a parent directory"))?;
    let archive_root = parent.join(".ledger-archive");
    match fs::symlink_metadata(&archive_root) {
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            return Err(AppError::invalid_input(format!(
                "archive path `{}` must be a directory, not a symbolic link",
                archive_root.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&archive_root).map_err(|error| error.to_string())?;
        }
        Err(error) => return Err(error.to_string().into()),
    }

    let base = format!("{name}-{timestamp}");
    let mut suffix = 0_u32;
    let target = loop {
        let candidate = archive_root.join(if suffix == 0 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        });
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {
                suffix = suffix.checked_add(1).ok_or_else(|| {
                    AppError::internal("project archive directory sequence is exhausted")
                })?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break candidate,
            Err(error) => return Err(error.to_string().into()),
        }
    };
    fs::rename(source, &target).map_err(|error| {
        AppError::internal(format!(
            "failed to archive `{}` as `{}`: {error}",
            source.display(),
            target.display()
        ))
    })?;
    Ok(target)
}

#[tauri::command]
#[specta::specta]
pub async fn project_import_file(
    source: String,
    state: State<'_, AppState>,
) -> CommandResult<ledger_types::ImportedFile> {
    let project_dir = crate::project::resolve(&state)?;
    let source = PathBuf::from(source);
    blocking(move || store::import_file(&project_dir, &source))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn project_list_imported_files(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_types::ImportedFile>> {
    let project_dir = crate::project::resolve(&state)?;
    let files = blocking(move || store::list_imported_files(&project_dir)).await?;
    files.map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn project_list_generated_files(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_types::GeneratedFile>> {
    let project_dir = crate::project::resolve(&state)?;
    let files = blocking(move || store::list_generated_files(&project_dir)).await?;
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
    content_hash: Option<String>,
    state: State<'_, AppState>,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    blocking(move || {
        ledger_workspace::preview::read_internal(
            Path::new(&project_dir),
            &path,
            content_hash.as_deref(),
        )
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

/// Lists immutable conversational transform definitions newest first (ADR-048).
#[tauri::command]
#[specta::specta]
pub async fn transform_script_list(
    state: State<'_, AppState>,
) -> CommandResult<Vec<ledger_types::TransformScript>> {
    let project_dir = crate::project::resolve(&state)?;
    let pool = ledger_db::open(&project_dir)
        .await
        .map_err(AppError::from)?;
    ledger_db::ContentStore::new(&project_dir, pool)
        .await
        .map_err(AppError::from)?
        .list_transform_scripts()
        .await
        .map_err(AppError::from)
}

/// Reads the complete immutable source of one conversational transform (ADR-048).
#[tauri::command]
#[specta::specta]
pub async fn transform_script_read(
    script_id: String,
    state: State<'_, AppState>,
) -> CommandResult<String> {
    let project_dir = crate::project::resolve(&state)?;
    let pool = ledger_db::open(&project_dir)
        .await
        .map_err(AppError::from)?;
    ledger_db::ContentStore::new(&project_dir, pool)
        .await
        .map_err(AppError::from)?
        .transform_script_source(&script_id)
        .await
        .map_err(AppError::from)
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
            projects_root: config.projects_root,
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
    expected_dag_hash: String,
) -> CommandResult<TaskDto> {
    let project_dir = project(&state)?;
    let row = blocking(move || {
        ledger_workspace::task::confirm_dag(
            &project_dir,
            &task_id,
            expected_description_revision,
            Some(&expected_dag_hash),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_target_accepts_only_a_single_safe_directory_name() {
        let root = tempdir_path("root");
        assert_eq!(
            project_target(root.to_str().expect("utf-8 root"), "  demo  ").expect("valid name"),
            root.join("demo")
        );
        for name in [
            "",
            " ",
            ".",
            "..",
            ".ledger-archive",
            "a/b",
            "a\\b",
            "/tmp/demo",
        ] {
            assert!(
                project_target(root.to_str().expect("utf-8 root"), name).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn archive_releases_the_original_path_for_a_blank_same_name_project() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("demo");
        fs::create_dir(&source).expect("project");
        fs::write(source.join("marker"), "old data").expect("marker");
        let mut config = AppConfig {
            projects: vec![source.to_string_lossy().into_owned()],
            project_dir: Some(source.to_string_lossy().into_owned()),
            projects_root: directory.path().to_string_lossy().into_owned(),
            ..AppConfig::default()
        };

        let archived = archive_configured_project(
            &mut config,
            source.to_str().expect("utf-8 source"),
            42,
            |_| Ok(()),
        )
        .expect("archive");

        assert!(!source.exists());
        assert_eq!(
            fs::read_to_string(archived.join("marker")).expect("archived marker"),
            "old data"
        );
        assert!(config.projects.is_empty());
        assert_eq!(config.project_dir, None);

        let recreated = project_target(&config.projects_root, "demo").expect("same name target");
        fs::create_dir(&recreated).expect("blank recreation");
        assert!(!recreated.join("marker").exists());
    }

    #[test]
    fn archive_uses_a_numeric_suffix_when_the_timestamp_target_is_occupied() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("demo");
        fs::create_dir(&source).expect("project");
        let archive_root = directory.path().join(".ledger-archive");
        fs::create_dir(&archive_root).expect("archive root");
        fs::create_dir(archive_root.join("demo-42")).expect("occupied target");

        let archived = archive_project_directory(&source, 42).expect("archive");
        assert_eq!(archived, archive_root.join("demo-42-1"));
    }

    #[test]
    fn archive_rejects_unregistered_files_roots_and_symlinks() {
        let directory = tempfile::tempdir().expect("temp dir");
        let file = directory.path().join("file");
        fs::write(&file, "not a project").expect("file");
        assert!(archive_project_directory(&file, 42).is_err());
        assert!(archive_project_directory(Path::new("/"), 42).is_err());

        let source = directory.path().join("registered");
        fs::create_dir(&source).expect("project");
        let mut config = AppConfig::default();
        assert!(archive_configured_project(
            &mut config,
            source.to_str().expect("utf-8"),
            42,
            |_| Ok(())
        )
        .is_err());
        assert!(source.exists());

        #[cfg(unix)]
        {
            let target = directory.path().join("target");
            let link = directory.path().join("link");
            fs::create_dir(&target).expect("target");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            assert!(archive_project_directory(&link, 42).is_err());
            assert!(target.exists());
        }
    }

    #[test]
    fn archive_restores_the_directory_and_config_when_saving_fails() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("demo");
        fs::create_dir(&source).expect("project");
        fs::write(source.join("marker"), "preserved").expect("marker");
        let original = AppConfig {
            projects: vec![source.to_string_lossy().into_owned()],
            project_dir: Some(source.to_string_lossy().into_owned()),
            ..AppConfig::default()
        };
        let mut config = original.clone();

        let error = archive_configured_project(
            &mut config,
            source.to_str().expect("utf-8 source"),
            42,
            |_| Err(String::from("disk full")),
        )
        .expect_err("save failure");

        assert!(error.message.contains("disk full"));
        assert_eq!(
            fs::read_to_string(source.join("marker")).expect("restored marker"),
            "preserved"
        );
        assert!(!directory.path().join(".ledger-archive/demo-42").exists());
        assert_eq!(config.projects, original.projects);
        assert_eq!(config.project_dir, original.project_dir);
    }

    fn tempdir_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }
}
