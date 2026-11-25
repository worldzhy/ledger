//! The only place that decides which workspace a command acts on.
//!
//! Every session belongs to a project, so the project workspace is the only
//! one a command can target. [`project`] is reserved for commands whose
//! contract is the active project itself; [`resolve`] is the session-aware
//! equivalent kept for API symmetry.

use std::path::PathBuf;

use crate::AppState;

/// Active project workspace.
pub(crate) fn project(state: &AppState) -> Result<PathBuf, String> {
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

/// Resolves the workspace a session command should act on.
///
/// All sessions live inside the active project workspace, so this currently
/// delegates directly to [`project`]. Kept as the entry point so the caller
/// signatures (scope + session_id) remain stable.
pub(crate) fn resolve(
    state: &AppState,
) -> Result<PathBuf, String> {
    project(state)
}
