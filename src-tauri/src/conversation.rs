//! Conversation commands: session lifecycle, the model loop entry points and
//! the approval cards that gate it.

use std::path::PathBuf;

use ledger_agent_tools::{audit, capabilities, session};
use ledger_types::{ConversationSession, ConversationSummary, PromptCapabilitySource};
use ledger_workspace::store;
use tauri::{AppHandle, State};

use crate::error::{AppError, CommandResult};
use crate::project;
use crate::runtime::runtime_for;
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn list_sessions(state: State<'_, AppState>) -> CommandResult<Vec<ConversationSummary>> {
    session::list(&project::project(&state)?, 50).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn create_session(state: State<'_, AppState>) -> CommandResult<ConversationSession> {
    session::create(&project::project(&state)?).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn load_session(
    state: State<'_, AppState>,
    session_id: String,
) -> CommandResult<ConversationSession> {
    let project_dir = project::resolve(&state)?;
    session::load(&project_dir, &session_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn context_records(
    state: State<'_, AppState>,
    session_id: String,
) -> CommandResult<Vec<ledger_types::ContextRecord>> {
    let project_dir = project::resolve(&state)?;
    let dir = session::dir(&project_dir, &session_id).map_err(AppError::from)?;
    store::read_jsonl(&dir.join(audit::CONTEXT_FILE)).map_err(AppError::from)
}

fn capability_root(
    app: &AppHandle,
    state: &State<'_, AppState>,
    source: PromptCapabilitySource,
) -> CommandResult<PathBuf> {
    match source {
        PromptCapabilitySource::Global => crate::storage::config_dir(app).map_err(AppError::from),
        PromptCapabilitySource::Project => Ok(project::project(state)
            .map_err(AppError::from)?
            .join(".ledger")),
    }
}

#[tauri::command]
#[specta::specta]
pub fn prompt_capabilities(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<PromptCapabilitySource>,
) -> CommandResult<ledger_types::PromptCapabilities> {
    if let Some(source) = source {
        let root = capability_root(&app, &state, source)?;
        return capabilities::load_scope(&root, source).map_err(AppError::from);
    }
    let personal = crate::storage::config_dir(&app).map_err(AppError::from)?;
    let project_dir = project::project(&state).ok();
    capabilities::load(&personal, project_dir.as_deref()).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub fn save_prompt_capability(
    app: AppHandle,
    state: State<'_, AppState>,
    input: ledger_types::PromptCapabilityInput,
) -> CommandResult<ledger_types::PromptCapabilities> {
    let source = input.source;
    let root = capability_root(&app, &state, source)?;
    capabilities::save(&root, &input).map_err(AppError::from)?;
    capabilities::load_scope(&root, source).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub fn delete_prompt_capability(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: ledger_types::PromptCapabilityKind,
    source: PromptCapabilitySource,
    slug: String,
) -> CommandResult<ledger_types::PromptCapabilities> {
    let root = capability_root(&app, &state, source)?;
    capabilities::delete(&root, kind, &slug).map_err(AppError::from)?;
    capabilities::load_scope(&root, source).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    text: String,
    skill_ids: Vec<String>,
) -> CommandResult<ConversationSession> {
    let project_dir = project::resolve(&state)?;
    let personal = crate::storage::config_dir(&app).map_err(AppError::from)?;
    let catalog = capabilities::load(&personal, Some(&project_dir)).map_err(AppError::from)?;
    let skills = capabilities::resolve_skills(&catalog, &skill_ids).map_err(AppError::from)?;
    let runtime = runtime_for(app, &state, project_dir)?;
    runtime
        .send_turn(&session_id, &text, &skills)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn resolve_approval(
    state: State<'_, AppState>,
    session_id: String,
    call_id: String,
    action: ledger_types::ApprovalAction,
) -> CommandResult<()> {
    let pending = {
        let mut guard = state
            .approvals
            .lock()
            .map_err(|_| AppError::internal("approval lock poisoned"))?;
        guard.remove(&(session_id, call_id))
    };
    let pending = pending.ok_or_else(|| AppError::not_found("approval request not found"))?;

    let decision = ledger_types::ApprovalDecision {
        action,
        decided_at: store::now(),
    };
    let _ = pending.sender.send(decision);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn pending_approvals(
    state: State<'_, AppState>,
    session_id: String,
) -> CommandResult<Vec<ledger_types::ApprovalRequest>> {
    let guard = state
        .approvals
        .lock()
        .map_err(|_| AppError::internal("approval lock poisoned"))?;
    Ok(guard
        .iter()
        .filter(|((pending_session, _), _)| pending_session == &session_id)
        .map(|(_, pending)| pending.request.clone())
        .collect())
}

/// Explicit `model.infer` entry point. Never callable from the conversation
/// loop, and always confirmed per call.
#[tauri::command]
#[specta::specta]
pub async fn run_model_infer(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    endpoint_id: Option<String>,
    input_path: String,
    instruction: String,
) -> CommandResult<ConversationSession> {
    let arguments = serde_json::json!({
        "endpointId": endpoint_id,
        "inputPath": input_path,
        "instruction": instruction,
    })
    .to_string();
    let project_dir = project::resolve(&state)?;
    let runtime = runtime_for(app, &state, project_dir)?;
    runtime
        .run_explicit_tool(&session_id, "model.infer", &arguments)
        .await
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn rename_session(
    state: State<'_, AppState>,
    session_id: String,
    title: String,
) -> CommandResult<ConversationSession> {
    let project_dir = project::project(&state)?;
    session::rename(&project_dir, &session_id, title).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn toggle_session_pinned(
    state: State<'_, AppState>,
    session_id: String,
) -> CommandResult<ConversationSession> {
    let project_dir = project::project(&state)?;
    session::toggle_pinned(&project_dir, &session_id).map_err(AppError::from)
}
