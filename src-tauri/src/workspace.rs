//! The only place that decides which workspace a command acts on.
//!
//! Project sessions and temporary sessions share one workspace layout, so a
//! forgotten scope silently points a command at the wrong directory. Every
//! session-aware command goes through [`resolve`]; [`project`] is reserved for
//! commands whose contract is the active project itself.

use std::path::PathBuf;

use ledger_core::SessionScope;
use ledger_tools::session;
use tauri::{AppHandle, Manager, State};

use crate::AppState;

/// Active project workspace.
///
/// Only for commands that cannot run inside a temporary session (project
/// catalog and the data workbench). Anything else must use [`resolve`].
pub(crate) fn project(state: &State<'_, AppState>) -> Result<PathBuf, String> {
    let guard = state
        .config
        .lock()
        .map_err(|_| String::from("state lock poisoned"))?;
    guard
        .workspace
        .clone()
        .map(PathBuf::from)
        .ok_or_else(|| String::from("select a workspace first"))
}

/// Root of the per-session workspaces used by temporary sessions.
pub(crate) fn scratch_root(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|directory| directory.join("scratch"))
        .map_err(|error| error.to_string())
}

/// Resolves the workspace a command should act on.
///
/// Project sessions (the default) share the active project workspace, while a
/// temporary session owns the scratch workspace named after its id.
pub(crate) fn resolve(
    app: &AppHandle,
    state: &State<'_, AppState>,
    scope: Option<SessionScope>,
    session_id: Option<&str>,
) -> Result<PathBuf, String> {
    match scope.unwrap_or_default() {
        SessionScope::Project => project(state),
        SessionScope::Temporary => {
            let id =
                session_id.ok_or_else(|| String::from("a temporary session needs a session id"))?;
            session::temporary_workspace(&scratch_root(app)?, id).map_err(|error| error.to_string())
        }
    }
}
