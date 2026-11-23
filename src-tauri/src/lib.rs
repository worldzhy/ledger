mod commands;
mod storage;

use std::sync::Mutex;

use ledger_core::{EngineKind, NetworkPolicy, ResourceLimits, SelfCheckReport};
use serde::{Deserialize, Serialize};
use tauri::Manager;

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub self_check: Mutex<Option<SelfCheckReport>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub engine: Option<EngineKind>,
    pub workspace: Option<String>,
    pub network: NetworkPolicy,
    pub limits: ResourceLimits,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            engine: None,
            workspace: None,
            network: NetworkPolicy::default(),
            limits: ResourceLimits::default(),
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let config = storage::load(app.handle()).unwrap_or_default();
            let self_check = storage::load_self_check(app.handle());
            app.manage(AppState {
                config: Mutex::new(config),
                self_check: Mutex::new(self_check),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_snapshot,
            commands::select_engine,
            commands::prepare_environment,
            commands::set_workspace,
            commands::run_command,
            commands::restore_snapshot,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run ledger");
}
