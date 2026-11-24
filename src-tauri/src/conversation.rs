use std::path::PathBuf;
use std::sync::Arc;

use ledger_agent::{ApprovalGate, EventSink};
use ledger_core::{
    ApprovalRequest, ChatRole, ConnectionProfile, ContextPolicy, ConversationSession,
    ConversationSummary, DbDriver, ModelSettings, PolicyAction, ProjectPolicy, TestOutcome,
    ToolCallRecord, ToolCategory, ToolStatus,
};
use ledger_tools::credentials::{CredentialStore, KeychainStore};
use ledger_tools::{config, policy, session, store, tools};
use tauri::{AppHandle, State};

use crate::agent::{self, TauriApproval};
use crate::runner::EngineRunner;
use crate::AppState;

fn workspace_of(state: &State<'_, AppState>) -> Result<PathBuf, String> {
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

fn model_key(endpoint: &ledger_core::ModelEndpoint) -> Result<String, String> {
    if endpoint.credential_ref.is_empty() {
        return Ok(String::new());
    }
    KeychainStore::new()
        .get(&endpoint.credential_ref)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn list_sessions(state: State<'_, AppState>) -> Result<Vec<ConversationSummary>, String> {
    let workspace = workspace_of(&state)?;
    session::list(&workspace, 50).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_session(state: State<'_, AppState>) -> Result<ConversationSession, String> {
    let workspace = workspace_of(&state)?;
    session::create(&workspace).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn load_session(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ConversationSession, String> {
    let workspace = workspace_of(&state)?;
    session::load(&workspace, &session_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn context_records(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Vec<ledger_core::ContextRecord>, String> {
    let workspace = workspace_of(&state)?;
    let dir = session::dir(&workspace, &session_id).map_err(|error| error.to_string())?;
    store::read_jsonl(&dir.join(ledger_tools::audit::CONTEXT_FILE))
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    text: String,
) -> Result<ConversationSession, String> {
    let workspace = workspace_of(&state)?;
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
    let runner = Arc::new(EngineRunner {
        app: app.clone(),
        config: config_snapshot.clone(),
        self_check,
    });
    let runtime = agent::runtime(
        workspace,
        app,
        state.approvals.clone(),
        state.turn_locks.clone(),
        state.http.clone(),
        agent::ToolServices {
            runner,
            connector: state.connector.clone(),
            limits: config_snapshot.limits,
        },
    );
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

#[tauri::command]
pub async fn model_settings(state: State<'_, AppState>) -> Result<ModelSettings, String> {
    let workspace = workspace_of(&state)?;
    config::load_model(&workspace).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn save_model_settings(
    state: State<'_, AppState>,
    settings: ModelSettings,
) -> Result<ModelSettings, String> {
    let workspace = workspace_of(&state)?;
    let mut settings = settings;

    for endpoint in &mut settings.endpoints {
        endpoint.label = endpoint.label.trim().to_string();
        endpoint.base_url = endpoint.base_url.trim().trim_end_matches('/').to_string();
        endpoint.model = endpoint.model.trim().to_string();
        if endpoint.id.trim().is_empty() {
            endpoint.id = store::new_id();
        }
        if endpoint.credential_ref.trim().is_empty() {
            endpoint.credential_ref = store::new_id();
        }
        if endpoint.label.is_empty() {
            return Err(String::from("endpoint label must not be empty"));
        }
        if !(endpoint.base_url.starts_with("http://") || endpoint.base_url.starts_with("https://"))
        {
            return Err(String::from(
                "endpoint base URL must start with http:// or https://",
            ));
        }
        if endpoint.model.is_empty() {
            return Err(String::from("endpoint model must not be empty"));
        }
    }

    let mut ids = settings
        .endpoints
        .iter()
        .map(|endpoint| endpoint.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    if ids.len() != settings.endpoints.len() {
        return Err(String::from("endpoint ids must be unique"));
    }

    if let Some(selected) = &settings.endpoint_id {
        if !settings
            .endpoints
            .iter()
            .any(|endpoint| &endpoint.id == selected)
        {
            settings.endpoint_id = settings
                .endpoints
                .first()
                .map(|endpoint| endpoint.id.clone());
        }
    } else {
        settings.endpoint_id = settings
            .endpoints
            .first()
            .map(|endpoint| endpoint.id.clone());
    }

    config::save_model(&workspace, &settings).map_err(|error| error.to_string())?;
    Ok(settings)
}

#[tauri::command]
pub async fn save_model_credential(
    state: State<'_, AppState>,
    endpoint_id: String,
    api_key: String,
) -> Result<(), String> {
    let workspace = workspace_of(&state)?;
    let settings = config::load_model(&workspace).map_err(|error| error.to_string())?;
    let endpoint = settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == endpoint_id)
        .ok_or_else(|| format!("model endpoint `{endpoint_id}` not found"))?;
    let store = KeychainStore::new();
    if api_key.trim().is_empty() {
        store
            .delete(&endpoint.credential_ref)
            .map_err(|error| error.to_string())
    } else {
        store
            .set(&endpoint.credential_ref, api_key.trim())
            .map_err(|error| error.to_string())
    }
}

#[tauri::command]
pub async fn test_model(
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<TestOutcome, String> {
    let workspace = workspace_of(&state)?;
    let settings = config::load_model(&workspace).map_err(|error| error.to_string())?;
    let endpoint = settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == endpoint_id)
        .ok_or_else(|| format!("model endpoint `{endpoint_id}` not found"))?;
    let api_key = match model_key(endpoint) {
        Ok(key) => key,
        Err(error) => {
            return Ok(TestOutcome {
                ok: false,
                detail: error,
            })
        }
    };
    Ok(tools::model::test(&state.http, endpoint, &api_key).await)
}

#[tauri::command]
pub async fn connections(state: State<'_, AppState>) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace_of(&state)?;
    Ok(config::load_connections(&workspace)
        .map_err(|error| error.to_string())?
        .connections)
}

#[tauri::command]
pub async fn save_connection(
    state: State<'_, AppState>,
    mut connection: ConnectionProfile,
    credential: Option<String>,
) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace_of(&state)?;
    let mut file = config::load_connections(&workspace).map_err(|error| error.to_string())?;

    connection.label = connection.label.trim().to_string();
    connection.endpoint = connection.endpoint.trim().to_string();
    if connection.id.trim().is_empty() {
        connection.id = store::new_id();
    }
    if connection.label.is_empty() {
        return Err(String::from("connection label must not be empty"));
    }
    if !connection.read_only {
        return Err(String::from("only read-only connections are supported"));
    }
    if matches!(connection.driver, DbDriver::Sqlite | DbDriver::Postgres) {
        // SQL addresses live in the DSN; keep a stale endpoint out of the profile.
        connection.endpoint.clear();
    }
    tools::db::validate_endpoint(&connection).map_err(|error| error.to_string())?;

    let credential = credential
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = credential.as_deref() {
        tools::db::validate_credential(&connection, value).map_err(|error| error.to_string())?;
    }

    let existing = file
        .connections
        .iter()
        .find(|existing| existing.id == connection.id)
        .map(|existing| (existing.driver, existing.credential_ref.clone()));
    match &existing {
        None => {
            if credential.is_none() && !matches!(connection.driver, DbDriver::Http) {
                return Err(String::from(
                    "a new SQL, S3 or Snowflake connection needs its credential",
                ));
            }
        }
        Some((driver, _)) => {
            if *driver != connection.driver && credential.is_none() {
                return Err(String::from(
                    "changing the connection driver requires a new credential",
                ));
            }
        }
    }

    // HTTP credentials are optional, so a public endpoint keeps an empty
    // reference and the connector receives no auth material.
    if connection.credential_ref.trim().is_empty()
        && (credential.is_some() || !matches!(connection.driver, DbDriver::Http))
    {
        connection.credential_ref = store::new_id();
    }

    if let Some(existing) = file
        .connections
        .iter_mut()
        .find(|existing| existing.id == connection.id)
    {
        *existing = connection.clone();
    } else {
        file.connections.push(connection.clone());
    }
    config::save_connections(&workspace, &file).map_err(|error| error.to_string())?;

    if let Some(credential) = credential {
        KeychainStore::new()
            .set(&connection.credential_ref, &credential)
            .map_err(|error| error.to_string())?;
    }
    Ok(file.connections)
}

#[tauri::command]
pub async fn delete_connection(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace_of(&state)?;
    let mut file = config::load_connections(&workspace).map_err(|error| error.to_string())?;
    let credential_ref = file
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .map(|connection| connection.credential_ref.clone());
    file.connections.retain(|connection| connection.id != id);
    config::save_connections(&workspace, &file).map_err(|error| error.to_string())?;
    if let Some(reference) = credential_ref.filter(|reference| !reference.trim().is_empty()) {
        let _ = KeychainStore::new().delete(&reference);
    }
    Ok(file.connections)
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    id: String,
) -> Result<TestOutcome, String> {
    let workspace = workspace_of(&state)?;
    let file = config::load_connections(&workspace).map_err(|error| error.to_string())?;
    let connection = file
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| format!("connection `{id}` not found"))?;
    Ok(tools::db::test(connection, &KeychainStore::new(), state.connector.as_ref()).await)
}

#[tauri::command]
pub async fn project_policy(state: State<'_, AppState>) -> Result<ProjectPolicy, String> {
    let workspace = workspace_of(&state)?;
    policy::load(&workspace).map_err(|error| error.to_string())
}

/// Replaces the context section while keeping every existing grant, so
/// tightening or opening samples never silently resets approvals.
#[tauri::command]
pub async fn save_context_policy(
    state: State<'_, AppState>,
    context: ContextPolicy,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace_of(&state)?;
    let mut project_policy = policy::load(&workspace).map_err(|error| error.to_string())?;
    project_policy.context = context;
    policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
pub async fn revoke_grant(
    state: State<'_, AppState>,
    tool: String,
    target: String,
    category: ToolCategory,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace_of(&state)?;
    let mut project_policy = policy::load(&workspace).map_err(|error| error.to_string())?;
    policy::revoke(&mut project_policy, &tool, &target, category);
    policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
}

#[tauri::command]
pub async fn revoke_connection_grant(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    action: PolicyAction,
) -> Result<ProjectPolicy, String> {
    let workspace = workspace_of(&state)?;
    let mut project_policy = policy::load(&workspace).map_err(|error| error.to_string())?;
    policy::revoke_connection(&mut project_policy, &connection_id, &resource, action);
    policy::save(&workspace, &project_policy).map_err(|error| error.to_string())?;
    Ok(project_policy)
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
) -> Result<ConversationSession, String> {
    // The explicit entry point shares the session transcript with the agent
    // loop, so it must take the same per-session lock.
    let _turn = state.turn_locks.acquire(&session_id).await;
    let workspace = workspace_of(&state)?;
    let credentials = Arc::new(KeychainStore::new());
    let context =
        tools::ToolContext::load(&workspace, &session_id, credentials, state.http.clone())
            .map_err(|error| error.to_string())?;

    let arguments = serde_json::json!({
        "endpointId": endpoint_id,
        "inputPath": input_path,
        "instruction": instruction,
    })
    .to_string();
    let plan = tools::Registry::builtin()
        .plan("model.infer", &arguments, &context)
        .map_err(|error| error.to_string())?;
    let prepared = plan.prepared().clone();
    let call_id = store::new_id();
    let started_at = store::now();

    let approval = TauriApproval::new(app.clone(), state.approvals.clone());
    let request = ApprovalRequest {
        id: call_id.clone(),
        tool: prepared.tool.clone(),
        target: prepared.target.clone(),
        category: prepared.category,
        summary: prepared.summary.clone(),
        impact: prepared.impact.clone(),
        reversible: prepared.reversible,
        fields: prepared.fields.clone(),
        permanent_allowed: false,
    };
    let decision = approval
        .decide(&session_id, &request)
        .await
        .map_err(|error| error.to_string())?;

    let mut session = session::load(&workspace, &session_id).map_err(|error| error.to_string())?;
    let events = agent::events(app);
    if !decision.is_allowed() {
        let record = ToolCallRecord {
            id: call_id.clone(),
            tool: prepared.tool.clone(),
            target: prepared.target.clone(),
            category: prepared.category,
            request_summary: prepared.summary.clone(),
            request_hash: prepared.request_hash.clone(),
            approval: Some(decision.clone()),
            authorization: Some(decision.source()),
            status: ToolStatus::Denied,
            bytes_in: 0,
            bytes_out: 0,
            artifact_path: None,
            artifact_hash: None,
            row_count: None,
            error_code: Some(String::from("denied")),
            error_message: Some(String::from("用户拒绝了本次模型分析请求")),
            started_at: started_at.clone(),
            finished_at: store::now(),
            duration_ms: 0,
            session_id: session_id.clone(),
            run_id: None,
        };
        ledger_tools::audit::append_tool_call(
            &session::dir(&workspace, &session_id).map_err(|e| e.to_string())?,
            &record,
        )
        .map_err(|error| error.to_string())?;

        let notice = session::new_message(
            ChatRole::System,
            "用户拒绝了本次模型分析请求，没有发送文件内容。",
        );
        session::append(&mut session, notice.clone());
        session::save(&workspace, &session).map_err(|error| error.to_string())?;
        events.emit(ledger_core::AgentEvent::message(&session_id, &notice));
        events.emit(ledger_core::AgentEvent::tool_finished(&session_id, &record));
        return Ok(session);
    }

    let result = plan.execute(&context, &call_id).await;
    let record = ToolCallRecord {
        id: call_id.clone(),
        tool: prepared.tool.clone(),
        target: prepared.target.clone(),
        category: prepared.category,
        request_summary: prepared.summary.clone(),
        request_hash: prepared.request_hash.clone(),
        approval: Some(decision.clone()),
        authorization: Some(decision.source()),
        status: result.status,
        bytes_in: result.bytes_in,
        bytes_out: result.bytes_out,
        artifact_path: result.artifact_path.clone(),
        artifact_hash: result.content_hash.clone(),
        row_count: result.row_count,
        error_code: result.error_code.clone(),
        error_message: result.error_message.clone(),
        started_at: started_at.clone(),
        finished_at: store::now(),
        duration_ms: result.duration_ms,
        session_id: session_id.clone(),
        run_id: None,
    };
    ledger_tools::audit::append_tool_call(
        &session::dir(&workspace, &session_id).map_err(|e| e.to_string())?,
        &record,
    )
    .map_err(|error| error.to_string())?;

    let content = match result.status {
        ToolStatus::Succeeded => format!(
            "模型分析完成：{}",
            result.artifact_path.clone().unwrap_or_default()
        ),
        _ => format!(
            "模型分析失败：{}",
            result
                .error_message
                .clone()
                .unwrap_or_else(|| String::from("unknown error"))
        ),
    };
    let mut message = session::new_message(ChatRole::Assistant, content);
    message.tool_name = Some(String::from("model.infer"));
    message.tool_result = Some(result);
    session::append(&mut session, message.clone());
    session::save(&workspace, &session).map_err(|error| error.to_string())?;
    events.emit(ledger_core::AgentEvent::message(&session_id, &message));
    events.emit(ledger_core::AgentEvent::tool_finished(&session_id, &record));
    Ok(session)
}
