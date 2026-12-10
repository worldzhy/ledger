//! Builds the agent runtime over one resolved project_dir.
//!
//! Every entry point that drives the shared conversation loop (send a message,
//! run an explicit tool, resume a run) goes through [`runtime_for`] so the
//! approval gate, event sink and companion processes are wired identically.

use std::path::PathBuf;
use std::sync::Arc;

use ledger_settings::credentials::{CredentialStore, KeychainStore};
use tauri::{AppHandle, State};

use crate::agent;
use crate::runner::EngineRunner;
use crate::AppState;

/// Reads the keychain entry referenced by an endpoint, if any.
pub(crate) fn model_key(endpoint: &ledger_types::ModelEndpoint) -> Result<String, String> {
    if endpoint.credential_ref.is_empty() {
        return Ok(String::new());
    }
    KeychainStore::new()
        .get(&endpoint.credential_ref)
        .map_err(|error| error.to_string())
}

pub(crate) fn runtime_for(
    app: AppHandle,
    state: &State<'_, AppState>,
    project_dir: PathBuf,
) -> Result<ledger_agent_runtime::conversation::AgentRuntime, String> {
    let config_snapshot = {
        state
            .config
            .lock()
            .map_err(|_| String::from("state lock poisoned"))?
            .clone()
    };
    let self_check = {
        state
            .self_check
            .lock()
            .map_err(|_| String::from("state lock poisoned"))?
            .clone()
    };
    let locale = {
        *state
            .locale
            .lock()
            .map_err(|_| String::from("state lock poisoned"))?
    };
    let runner = Arc::new(EngineRunner {
        app: app.clone(),
        self_check,
    });
    let global_root = crate::storage::config_dir(&app)?;
    let model_path = crate::storage::model_path(&app)?;
    Ok(agent::runtime(
        agent::RuntimePaths {
            project_dir,
            global_root,
            model_path,
        },
        app,
        state.approvals.clone(),
        state.turn_locks.clone(),
        state.http.clone(),
        agent::ToolServices {
            runner,
            connector: state.connector.clone(),
            limits: config_snapshot.limits,
            transform_runner: state.transform_runner.clone(),
        },
        locale,
    ))
}
