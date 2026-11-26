mod agent;
mod commands;
mod connections;
mod conversation;
mod data;
mod error;
mod model;
mod policy;
mod runner;
mod runtime;
mod storage;
mod workspace;

use std::sync::{Arc, Mutex};

use ledger_core::{EngineKind, ResourceLimits, SelfCheckReport};
use serde::{Deserialize, Serialize};
use tauri::Manager;
use tokio::sync::Mutex as AsyncMutex;

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub self_check: Mutex<Option<SelfCheckReport>>,
    pub approvals: agent::PendingApprovals,
    pub turn_locks: ledger_agent::TurnLocks,
    /// Companion connector host, spawned once at startup (ADR-012).
    pub connector: Arc<dyn ledger_tools::connector_client::ConnectorClient>,
    /// Serializes operations that mutate workspace files: runs, snapshot
    /// restore and task freezing. Session locks alone are not enough because
    /// two sessions share one workspace (ADR-004).
    pub workspace_lock: Arc<AsyncMutex<()>>,
    pub http: reqwest::Client,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub engine: Option<EngineKind>,
    pub workspace: Option<String>,
    /// Project directories, most recently opened first.
    pub projects: Vec<String>,
    pub limits: ResourceLimits,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let mut config = storage::load(app.handle()).unwrap_or_default();
            if let Some(workspace) = config.workspace.clone() {
                if !config.projects.contains(&workspace) {
                    config.projects.insert(0, workspace);
                    let _ = storage::save(app.handle(), &config);
                }
            }
            let self_check = storage::load_self_check(app.handle());
            // The connector host is part of the deployment: a missing or
            // unusable component stops startup instead of failing every
            // dataset call later (ADR-012 decision three).
            let connector = tauri::async_runtime::block_on(
                ledger_tools::connector_client::StdioConnectorClient::spawn(),
            )
            .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
            // Staging directories older than 24 hours without a manifest are
            // invisible leftovers; clean them off the startup path.
            if let Some(workspace) = config.workspace.clone() {
                std::thread::spawn(move || {
                    if let Err(error) = ledger_tools::dataset::cleanup_stale_staging(
                        std::path::Path::new(&workspace),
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
                    if let Some(workspace) = config.workspace.as_deref() {
                        let legacy =
                            ledger_tools::config::model_path(std::path::Path::new(workspace));
                        if legacy.is_file() {
                            if let Ok(settings) = ledger_tools::config::load_model_file(&legacy) {
                                let _ = ledger_tools::config::save_model_file(&path, &settings);
                            }
                        }
                    }
                }
            }
            app.manage(AppState {
                config: Mutex::new(config),
                self_check: Mutex::new(self_check),
                approvals: agent::PendingApprovals::default(),
                turn_locks: ledger_agent::TurnLocks::default(),
                connector: Arc::new(connector),
                workspace_lock: Arc::new(AsyncMutex::new(())),
                http: reqwest::Client::builder()
                    .user_agent("ledger/0.1")
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .expect("failed to build http client"),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_snapshot,
            commands::select_engine,
            commands::prepare_environment,
            commands::set_workspace,
            commands::create_project,
            commands::clear_workspace,
            commands::remove_project,
            commands::import_workspace_file,
            commands::workspace_data_files,
            commands::run_command,
            commands::run_task,
            commands::retry_analysis,
            commands::read_artifact,
            commands::trace_graph,
            commands::list_tasks,
            commands::list_analyses,
            commands::preview_analysis,
            commands::review_analysis_rows,
            commands::list_review_entries,
            commands::save_task,
            commands::delete_task,
            commands::restore_snapshot,
            commands::snapshot_usage,
            conversation::list_sessions,
            conversation::create_session,
            conversation::load_session,
            conversation::context_records,
            conversation::prompt_capabilities,
            conversation::save_prompt_capability,
            conversation::delete_prompt_capability,
            conversation::send_message,
            conversation::resolve_approval,
            conversation::pending_approvals,
            model::model_settings,
            model::save_model_settings,
            model::model_endpoint_views,
            model::save_model_credential,
            model::model_key_hints,
            model::test_model,
            connections::connections,
            connections::save_connection,
            connections::delete_connection,
            connections::test_connection,
            policy::project_policy,
            policy::save_context_policy,
            policy::revoke_grant,
            policy::revoke_connection_grant,
            conversation::run_model_infer,
            conversation::rename_session,
            conversation::toggle_session_pinned,
            data::data_catalog,
            data::data_discover,
            data::data_extract,
            data::data_batches,
            data::data_query,
            data::data_diff,
            data::data_diffs,
            data::data_preview,
            data::data_preview_diff,
            data::data_delete_batch,
            data::data_delete_diff,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run ledger");
}
