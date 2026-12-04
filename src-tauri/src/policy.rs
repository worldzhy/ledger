//! Project policy: context sampling rules and the grants kept alongside them.

use ledger_types::{ContextPolicy, PolicyAction, ProjectPolicy, ToolCategory};
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project;
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn policy_get(state: State<'_, AppState>) -> CommandResult<ProjectPolicy> {
    let project_dir = project::resolve(&state)?;
    ledger_agent_tools::policy::load(&project_dir).map_err(AppError::from)
}

/// Replaces the context section while keeping every existing grant, so
/// tightening or opening samples never silently resets approvals.
#[tauri::command]
#[specta::specta]
pub async fn policy_save_context(
    state: State<'_, AppState>,
    context: ContextPolicy,
) -> CommandResult<ProjectPolicy> {
    let project_dir = project::resolve(&state)?;
    let mut project_policy =
        ledger_agent_tools::policy::load(&project_dir).map_err(|error| error.to_string())?;
    project_policy.context = context;
    ledger_agent_tools::policy::save(&project_dir, &project_policy)
        .map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
#[specta::specta]
pub async fn policy_revoke_grant(
    state: State<'_, AppState>,
    tool: String,
    target: String,
    category: ToolCategory,
) -> CommandResult<ProjectPolicy> {
    let project_dir = project::resolve(&state)?;
    let mut project_policy =
        ledger_agent_tools::policy::load(&project_dir).map_err(|error| error.to_string())?;
    ledger_agent_tools::policy::revoke(&mut project_policy, &tool, &target, category);
    ledger_agent_tools::policy::save(&project_dir, &project_policy)
        .map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
#[specta::specta]
pub async fn policy_revoke_connection_grant(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    action: PolicyAction,
) -> CommandResult<ProjectPolicy> {
    let project_dir = project::resolve(&state)?;
    let mut project_policy =
        ledger_agent_tools::policy::load(&project_dir).map_err(|error| error.to_string())?;
    ledger_agent_tools::policy::revoke_connection(
        &mut project_policy,
        &connection_id,
        &resource,
        action,
    );
    ledger_agent_tools::policy::save(&project_dir, &project_policy)
        .map_err(|error| error.to_string())?;
    Ok(project_policy)
}
