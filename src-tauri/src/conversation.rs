//! Conversation commands: session lifecycle, the model loop entry points and
//! the approval cards that gate it.

use ledger_core::{ConversationSession, ConversationSummary, SessionScope};
use ledger_tools::{audit, session, store};
use tauri::{AppHandle, State};

use crate::runtime::runtime_for;
use crate::workspace;
use crate::AppState;

#[tauri::command]
pub async fn list_sessions(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Option<SessionScope>,
) -> Result<Vec<ConversationSummary>, String> {
    match scope.unwrap_or_default() {
        SessionScope::Project => {
            session::list(&workspace::project(&state)?, 50).map_err(|error| error.to_string())
        }
        SessionScope::Temporary => {
            session::list_temporary(&workspace::scratch_root(&app)?, 50)
                .map_err(|error| error.to_string())
        }
    }
}

#[tauri::command]
pub async fn create_session(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Option<SessionScope>,
) -> Result<ConversationSession, String> {
    match scope.unwrap_or_default() {
        SessionScope::Project => session::create(&workspace::project(&state)?, SessionScope::Project)
            .map_err(|error| error.to_string()),
        SessionScope::Temporary => {
            session::create_temporary(&workspace::scratch_root(&app)?)
                .map_err(|error| error.to_string())
        }
    }
}

#[tauri::command]
pub async fn load_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    scope: Option<SessionScope>,
) -> Result<ConversationSession, String> {
    let workspace = workspace::resolve(&app, &state, scope, Some(&session_id))?;
    session::load(&workspace, &session_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn context_records(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    scope: Option<SessionScope>,
) -> Result<Vec<ledger_core::ContextRecord>, String> {
    let workspace = workspace::resolve(&app, &state, scope, Some(&session_id))?;
    let dir = session::dir(&workspace, &session_id).map_err(|error| error.to_string())?;
    store::read_jsonl(&dir.join(audit::CONTEXT_FILE)).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    text: String,
    scope: Option<SessionScope>,
) -> Result<ConversationSession, String> {
    let workspace = workspace::resolve(&app, &state, scope, Some(&session_id))?;
    let runtime = runtime_for(app, &state, workspace)?;
    runtime
        .send_turn(&session_id, &text)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn resolve_approval(
    state: State<'_, AppState>,
    session_id: String,
    call_id: String,
    action: ledger_core::ApprovalAction,
) -> Result<(), String> {
    let pending = {
        let mut guard = state
            .approvals
            .lock()
            .map_err(|_| String::from("approval lock poisoned"))?;
        guard.remove(&(session_id, call_id))
    };
    let pending = pending.ok_or_else(|| String::from("approval request not found"))?;

    let decision = ledger_core::ApprovalDecision {
        action,
        decided_at: store::now(),
    };
    let _ = pending.sender.send(decision);
    Ok(())
}

#[tauri::command]
pub async fn pending_approvals(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Vec<ledger_core::ApprovalRequest>, String> {
    let guard = state
        .approvals
        .lock()
        .map_err(|_| String::from("approval lock poisoned"))?;
    Ok(guard
        .iter()
        .filter(|((pending_session, _), _)| pending_session == &session_id)
        .map(|(_, pending)| pending.request.clone())
        .collect())
}

/// Explicit `model.infer` entry point. Never callable from the conversation
/// loop, and always confirmed per call.
#[tauri::command]
pub async fn run_model_infer(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    endpoint_id: Option<String>,
    input_path: String,
    instruction: String,
    scope: Option<SessionScope>,
) -> Result<ConversationSession, String> {
    let arguments = serde_json::json!({
        "endpointId": endpoint_id,
        "inputPath": input_path,
        "instruction": instruction,
    })
    .to_string();
    let workspace = workspace::resolve(&app, &state, scope, Some(&session_id))?;
    let runtime = runtime_for(app, &state, workspace)?;
    runtime
        .run_explicit_tool(&session_id, "model.infer", &arguments)
        .await
        .map_err(|error| error.to_string())
}
