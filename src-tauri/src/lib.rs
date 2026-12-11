mod agent;
#[cfg(test)]
mod bindings;
mod commands;
mod connections;
mod conversation;
mod error;
mod example_project;
mod model;
mod oauth;
mod policy;
mod project;
mod runner;
mod runtime;
mod storage;
mod transform_runner_impl;
mod workbench;

use std::sync::{Arc, Mutex};

use ledger_types::{EngineKind, LanguagePreference, Locale, ResourceLimits, SelfCheckReport};
use ledger_workspace::transform_runner::TransformRunner;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tokio::sync::Mutex as AsyncMutex;

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub self_check: Mutex<Option<SelfCheckReport>>,
    pub approvals: agent::PendingApprovals,
    pub turn_locks: ledger_agent_runtime::conversation::TurnLocks,
    /// Companion connector host, spawned once at startup (ADR-012).
    pub connector: Arc<dyn ledger_connector_client::ConnectorClient>,
    /// Serializes operations that mutate workspace files: runs, snapshot
    /// restore and task freezing. Session locks alone are not enough because
    /// two sessions share one workspace (ADR-004).
    pub project_dir_lock: Arc<AsyncMutex<()>>,
    pub http: reqwest::Client,
    /// Resolved effective locale, re-computed whenever the user switches
    /// language in-app (ADR-017 decision three).
    pub locale: Mutex<Locale>,
    /// Pending OAuth authorize flow (verifier + state), held in memory only.
    /// Cleared on callback or overwritten by a fresh login attempt.
    pub pending_oauth: Mutex<Option<oauth::PendingAuth>>,
    /// Sandboxed runner for DAG transform nodes (ADR-033). Agent-generated
    /// SQL/Python executes in a container, never in the trusted host process.
    pub transform_runner: Arc<dyn TransformRunner>,
    /// Whether a token set is stored, mirrored in memory so the IPC gate does
    /// not read the keychain on every command.
    pub session: oauth::Session,
}

/// Commands that must work before a session exists.
///
/// Everything else fails closed with `Unauthorized` until the user signs in,
/// so the login gate is not an interface-only convention: a renderer that
/// reaches the IPC surface directly (devtools, injected script) still cannot
/// touch projects, connections or data.
const SESSION_FREE_COMMANDS: &[&str] = &[
    "app_get_snapshot",
    "oauth_start_login",
    "oauth_handle_callback",
    "oauth_get_status",
    "oauth_logout",
];

fn command_requires_session(command: &str) -> bool {
    !SESSION_FREE_COMMANDS.contains(&command)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub engine: Option<EngineKind>,
    pub project_dir: Option<String>,
    /// Project directories, most recently opened first.
    pub projects: Vec<String>,
    /// Parent directory used for every newly created project.
    pub projects_root: String,
    pub limits: ResourceLimits,
    /// Interface language preference (ADR-017 decision one).
    #[serde(default)]
    pub language: LanguagePreference,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            engine: None,
            project_dir: None,
            projects: Vec::new(),
            projects_root: String::from("~"),
            limits: ResourceLimits::default(),
            language: LanguagePreference::default(),
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            let mut config = storage::load(app.handle()).unwrap_or_default();
            if config.project_dir.as_deref().is_some_and(|path| {
                example_project::is_example_project_path(std::path::Path::new(path))
            }) {
                config.project_dir = None;
                let _ = storage::save(app.handle(), &config);
            }
            if let Some(project_dir) = config.project_dir.clone() {
                if !config.projects.contains(&project_dir) {
                    config.projects.insert(0, project_dir);
                    let _ = storage::save(app.handle(), &config);
                }
            }
            let self_check = storage::load_self_check(app.handle());
            // Resolve the effective locale once at startup: the host owns this
            // decision so the interface and the model prompt never disagree
            // (ADR-017 decision three).
            let locale = resolve_locale(config.language);
            // Seed the IPC gate from the keychain once; later transitions are
            // driven by the login, logout and refresh paths.
            let session = oauth::Session::default();
            session.sync_from_keychain();
            // The connector host is part of the deployment: a missing or
            // unusable component stops startup instead of failing every
            // dataset call later (ADR-012 decision three).
            let connector = tauri::async_runtime::block_on(
                ledger_connector_client::StdioConnectorClient::spawn(),
            )
            .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
            // A run executes inline in its IPC command, so the previous process
            // can die mid-run and leave a row claiming `running` that no
            // command can settle. Repair it before the first snapshot renders.
            if let Some(project_dir) = config.project_dir.as_deref() {
                if let Err(error) = ledger_workspace::workbench::settle_interrupted_runs(
                    std::path::Path::new(project_dir),
                ) {
                    eprintln!("interrupted-run recovery failed: {error}");
                }
            }
            // The same death leaves `--rm` with nothing to remove, so the
            // container of that run keeps going. Every container we start
            // carries an owner label; reclaim them before a new run can start.
            if let Some(engine) = config.engine {
                match ledger_agent_runtime::reclaim::reclaim_orphans(engine) {
                    Ok(ids) if ids.is_empty() => {}
                    Ok(ids) => eprintln!("reclaimed {} orphaned container(s)", ids.len()),
                    Err(error) => eprintln!("container reclaim failed: {error}"),
                }
            }
            // Staging directories older than 24 hours without a manifest are
            // invisible leftovers; clean them off the startup path.
            if let Some(project_dir) = config.project_dir.clone() {
                std::thread::spawn(move || {
                    if let Err(error) = ledger_parquet_catalog::cleanup_stale_staging(
                        std::path::Path::new(&project_dir),
                    ) {
                        eprintln!("staging cleanup failed: {error}");
                    }
                });
            }
            // Model endpoints moved from per-workspace `.ledger/model.json` to
            // the application config; carry the last project's endpoints over
            // once so an existing setup keeps working.
            if let Ok(path) = storage::model_path(app.handle()) {
                if !path.is_file() {
                    if let Some(project_dir) = config.project_dir.as_deref() {
                        let legacy =
                            ledger_settings::config::model_path(std::path::Path::new(project_dir));
                        if legacy.is_file() {
                            if let Ok(settings) = ledger_settings::config::load_model_file(&legacy)
                            {
                                let _ = ledger_settings::config::save_model_file(&path, &settings);
                            }
                        }
                    }
                }
            }
            app.manage(AppState {
                config: Mutex::new(config),
                self_check: Mutex::new(self_check),
                approvals: agent::PendingApprovals::default(),
                turn_locks: ledger_agent_runtime::conversation::TurnLocks::default(),
                connector: Arc::new(connector),
                project_dir_lock: Arc::new(AsyncMutex::new(())),
                http: reqwest::Client::builder()
                    .user_agent("ledger/0.1")
                    .timeout(ledger_oauth::HTTP_TIMEOUT)
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .expect("failed to build http client"),
                locale: Mutex::new(locale),
                pending_oauth: Mutex::new(None),
                transform_runner: Arc::new(transform_runner_impl::TransformContainerRunner {
                    app: app.handle().clone(),
                }),
                session,
            });

            // Wire deep-link events from the OS into the frontend. The
            // frontend then routes the URL into `oauth_handle_callback`.
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let deep_link_handle = app.handle().clone();
                let deep_link = app.deep_link();
                // If the app was launched by a deep link, forward that URL now
                // so the callback flow can complete.
                if let Some(urls) = deep_link.get_current().unwrap_or(None) {
                    if let Some(url) = urls.first() {
                        let _ = deep_link_handle.emit(oauth::EVENT_DEEP_LINK, url.as_str());
                    }
                }
                deep_link.on_open_url(move |event| {
                    if let Some(url) = event.urls().first() {
                        let _ = deep_link_handle.emit(oauth::EVENT_DEEP_LINK, url.as_str());
                    }
                });
            }

            // Start the background OAuth token refresher.
            oauth::spawn_refresher(app.handle().clone());

            Ok(())
        })
        .invoke_handler(session_gated_handler())
        .run(tauri::generate_context!())
        .expect("failed to run ledger");
}

/// Wraps the generated command table with the session gate.
///
/// Tauri has no command middleware, so the gate sits in the invoke handler:
/// the command name decides whether a session is required, and the check fails
/// closed when state is unavailable. Commands never see the request otherwise.
fn session_gated_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
{
    // A plain `fn` pointer pins the runtime generic the macro leaves open.
    let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        commands::app_get_snapshot,
        commands::app_select_engine,
        commands::app_prepare_environment,
        commands::app_open_project,
        commands::project_create,
        commands::app_set_projects_root,
        commands::app_clear_project,
        commands::app_remove_project,
        commands::project_import_file,
        commands::project_list_imported_files,
        commands::project_list_generated_files,
        commands::project_read_artifact,
        commands::task_run_get_trace_graph,
        commands::transform_script_list,
        commands::transform_script_read,
        commands::transform_list,
        commands::transform_preview,
        commands::transform_review_rows,
        commands::transform_list_review_entries,
        commands::snapshot_restore,
        commands::snapshot_get_usage,
        conversation::conversation_create,
        conversation::conversation_load,
        conversation::conversation_list_context_records,
        conversation::policy_list_prompt_capabilities,
        conversation::policy_save_prompt_capability,
        conversation::policy_delete_prompt_capability,
        conversation::conversation_send_message,
        conversation::conversation_resolve_approval,
        conversation::conversation_list_pending_approvals,
        model::model_get_settings,
        model::model_save_settings,
        model::model_list_endpoint_views,
        model::model_save_credential,
        model::model_list_key_hints,
        model::model_test,
        connections::connection_list,
        connections::connection_save,
        connections::connection_delete,
        connections::connection_test,
        policy::policy_get,
        policy::policy_save_context,
        policy::policy_revoke_grant,
        policy::policy_revoke_connection_grant,
        conversation::model_infer,
        workbench::connection_get_catalog,
        workbench::connection_discover,
        workbench::connection_extract,
        workbench::connection_list_batches,
        workbench::task_run_manual_transform,
        workbench::dataset_diff,
        workbench::dataset_list_diffs,
        workbench::dataset_preview,
        workbench::dataset_preview_diff,
        workbench::connection_delete_batch,
        workbench::dataset_delete_diff,
        workbench::task_run_list_pending,
        workbench::task_get_graph,
        workbench::task_run_start,
        workbench::task_run_next,
        workbench::task_run_abort,
        workbench::task_run_preview,
        workbench::task_run_approve,
        workbench::task_run_cancel,
        workbench::task_run_list_by_task,
        workbench::task_create_restore,
        workbench::backup_list,
        commands::task_create,
        commands::task_list,
        commands::task_update_description,
        commands::task_confirm_dag,
        commands::task_update_status,
        commands::task_set_pinned,
        commands::task_delete,
        commands::app_set_language,
        oauth::oauth_start_login,
        oauth::oauth_handle_callback,
        oauth::oauth_get_status,
        oauth::oauth_logout,
    ];
    move |invoke| {
        if command_requires_session(invoke.message.command()) {
            let signed_in = invoke
                .message
                .webview()
                .app_handle()
                .try_state::<AppState>()
                .is_some_and(|state| state.session.is_logged_in());
            if !signed_in {
                invoke.resolver.reject(crate::error::AppError::new(
                    ledger_error_codes::ErrorCode::Unauthorized,
                    "sign in with your nightwatch account to use this command",
                ));
                return true;
            }
        }
        handler(invoke)
    }
}

/// Reads the host locale via `tauri-plugin-os` (ADR-017 decision three).
///
/// Returns a BCP-47 tag such as `zh-Hans-CN` or `en-US`; falls back to an
/// empty string when the OS does not expose one.
pub fn sys_locale() -> String {
    tauri_plugin_os::locale()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Resolves the user's stored preference into the effective locale
/// (ADR-017 decision two).
///
/// Explicit `Chinese` / `English` are adopted as-is. `System` reads the host
/// locale: any zh prefix maps to `Chinese`, everything else maps to
/// `English` (including unsupported languages such as `ja` or `de`).
pub fn resolve_locale(preference: LanguagePreference) -> Locale {
    match preference {
        LanguagePreference::Chinese => Locale::Chinese,
        LanguagePreference::English => Locale::English,
        LanguagePreference::System => {
            let system = sys_locale();
            if system.starts_with("zh") {
                Locale::Chinese
            } else {
                Locale::English
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pre_login_commands_are_session_free() {
        for allowed in SESSION_FREE_COMMANDS {
            assert!(
                !command_requires_session(allowed),
                "{allowed} must work before sign-in"
            );
        }
        for guarded in [
            "app_open_project",
            "task_run_manual_transform",
            "conversation_send_message",
            "connection_list",
            "task_run_start",
            "model_get_settings",
        ] {
            assert!(
                command_requires_session(guarded),
                "{guarded} must require a session"
            );
        }
    }

    #[test]
    fn session_mirror_follows_explicit_transitions() {
        let session = oauth::Session::default();
        assert!(!session.is_logged_in());
        session.set_logged_in(true);
        assert!(session.is_logged_in());
        session.set_logged_in(false);
        assert!(!session.is_logged_in());
    }
}
