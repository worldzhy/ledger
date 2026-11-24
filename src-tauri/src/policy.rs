//! Project policy: context sampling rules and the grants kept alongside them.

use ledger_core::{ContextPolicy, PolicyAction, ProjectPolicy, SessionScope, ToolCategory};
use tauri::{AppHandle, State};

use crate::workspace;
use crate::AppState;

#[tauri::command]
pub async fn project_policy(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    ledger_tools::policy::load(&workspace).map_err(|error| error.to_string())
}

/// Replaces the context section while keeping every existing grant, so
/// tightening or opening samples never silently resets approvals.
#[tauri::command]
pub async fn save_context_policy(
    app: AppHandle,
    state: State<'_, AppState>,
    context: ContextPolicy,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let mut project_policy =
        ledger_tools::policy::load(&workspace).map_err(|error| error.to_string())?;
    project_policy.context = context;
    ledger_tools::policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
pub async fn revoke_grant(
    app: AppHandle,
    state: State<'_, AppState>,
    tool: String,
    target: String,
    category: ToolCategory,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let mut project_policy =
        ledger_tools::policy::load(&workspace).map_err(|error| error.to_string())?;
    ledger_tools::policy::revoke(&mut project_policy, &tool, &target, category);
    ledger_tools::policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
pub async fn revoke_connection_grant(
    app: AppHandle,
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    action: PolicyAction,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let mut project_policy =
        ledger_tools::policy::load(&workspace).map_err(|error| error.to_string())?;
    ledger_tools::policy::revoke_connection(&mut project_policy, &connection_id, &resource, action);
    ledger_tools::policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
}
