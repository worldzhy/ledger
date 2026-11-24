use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::{ChatMessage, ChatRole, ConversationSession, ConversationSummary, SessionScope};

use crate::error::ToolError;
use crate::store;

pub const SESSION_FILE: &str = "session.json";

pub fn dir(workspace: &Path, id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(id)?;
    Ok(store::sessions_dir(workspace).join(id))
}

pub fn create(workspace: &Path, scope: SessionScope) -> Result<ConversationSession, ToolError> {
    let id = store::new_id();
    create_with_id(workspace, &id, scope)
}

/// Creates a temporary session whose private workspace is `<scratch_root>/<id>`.
///
/// Using the session id as the workspace directory keeps temporary sessions
/// self-contained: imports, `.ledger` audit files and outputs never mix with
/// another session or with a project.
pub fn create_temporary(scratch_root: &Path) -> Result<ConversationSession, ToolError> {
    let id = store::new_id();
    create_with_id(
        &temporary_workspace(scratch_root, &id)?,
        &id,
        SessionScope::Temporary,
    )
}

pub fn temporary_workspace(scratch_root: &Path, id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(id)?;
    Ok(scratch_root.join(id))
}

fn create_with_id(
    workspace: &Path,
    id: &str,
    scope: SessionScope,
) -> Result<ConversationSession, ToolError> {
    let now = store::now();
    let session = ConversationSession {
        id: id.to_string(),
        title: String::from("新会话"),
        scope,
        created_at: now.clone(),
        updated_at: now,
        messages: Vec::new(),
    };
    store::ensure_dir(&dir(workspace, id)?)?;
    save(workspace, &session)?;
    Ok(session)
}

pub fn load(workspace: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    let path = dir(workspace, id)?.join(SESSION_FILE);
    if !path.is_file() {
        return Err(ToolError::InvalidRequest(format!(
            "session `{id}` not found"
        )));
    }
    store::read_json_required(&path)
}

pub fn save(workspace: &Path, session: &ConversationSession) -> Result<(), ToolError> {
    let path = dir(workspace, &session.id)?.join(SESSION_FILE);
    store::write_json(&path, session)
}

pub fn list(workspace: &Path, limit: usize) -> Result<Vec<ConversationSummary>, ToolError> {
    summarize_dir(&store::sessions_dir(workspace), limit)
}

/// Lists temporary sessions whose private workspaces live under another root.
pub fn list_temporary(
    scratch_root: &Path,
    limit: usize,
) -> Result<Vec<ConversationSummary>, ToolError> {
    if !scratch_root.is_dir() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    for entry in fs::read_dir(scratch_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if store::validate_id(&id).is_err() {
            continue;
        }
        let session: ConversationSession = match load(&entry.path(), &id) {
            Ok(session) => session,
            Err(_) => continue,
        };
        summaries.push(summary_of(&session));
    }
    summaries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    summaries.truncate(limit);
    Ok(summaries)
}

fn summarize_dir(directory: &Path, limit: usize) -> Result<Vec<ConversationSummary>, ToolError> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path().join(SESSION_FILE);
        let session: ConversationSession = match store::read_json_required(&path) {
            Ok(session) => session,
            Err(_) => continue,
        };
        summaries.push(summary_of(&session));
    }
    summaries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    summaries.truncate(limit);
    Ok(summaries)
}

fn summary_of(session: &ConversationSession) -> ConversationSummary {
    ConversationSummary {
        id: session.id.clone(),
        title: session.title.clone(),
        scope: session.scope,
        updated_at: session.updated_at.clone(),
        message_count: session.messages.len() as u64,
    }
}

pub fn new_message(role: ChatRole, content: impl Into<String>) -> ChatMessage {
    ChatMessage {
        id: store::new_id(),
        role,
        created_at: store::now(),
        content: content.into(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_result: None,
    }
}

/// Derives a short session title from the first user message.
pub fn make_title(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::from("新会话");
    }
    let mut title: String = trimmed.chars().take(24).collect();
    if trimmed.chars().count() > 24 {
        title.push('…');
    }
    title
}

/// Appends a message and refreshes the timestamp.
pub fn append(session: &mut ConversationSession, message: ChatMessage) {
    session.messages.push(message);
    session.updated_at = store::now();
}

pub fn session_dir(workspace: &Path, id: &str) -> Result<PathBuf, ToolError> {
    dir(workspace, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_load_list_round_trip() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let mut session = create(workspace, SessionScope::Project).expect("create");
        append(&mut session, new_message(ChatRole::User, "分析销售数据"));
        session.title = make_title("分析销售数据");
        save(workspace, &session).expect("save");

        let loaded = load(workspace, &session.id).expect("load");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.title, "分析销售数据");
        assert_eq!(loaded.scope, SessionScope::Project);

        let summaries = list(workspace, 10).expect("list");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, session.id);
        assert_eq!(summaries[0].scope, SessionScope::Project);
    }

    #[test]
    fn temporary_sessions_use_a_private_workspace() {
        let directory = tempfile::tempdir().expect("temp dir");
        let scratch = directory.path().join("scratch");

        let session = create_temporary(&scratch).expect("create");
        assert_eq!(session.scope, SessionScope::Temporary);

        let workspace = temporary_workspace(&scratch, &session.id).expect("workspace");
        assert_eq!(workspace, scratch.join(&session.id));
        assert_eq!(
            load(&workspace, &session.id).expect("load").scope,
            SessionScope::Temporary
        );

        let summaries = list_temporary(&scratch, 10).expect("list");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, session.id);
        assert_eq!(summaries[0].scope, SessionScope::Temporary);
    }

    #[test]
    fn legacy_sessions_default_to_project_scope() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let session = create(workspace, SessionScope::Project).expect("create");
        let path = dir(workspace, &session.id).expect("dir").join(SESSION_FILE);
        let legacy = serde_json::json!({
            "id": session.id,
            "title": "旧会话",
            "createdAt": session.created_at,
            "updatedAt": session.updated_at,
            "messages": [],
        });
        std::fs::write(&path, serde_json::to_string(&legacy).expect("json")).expect("write");

        assert_eq!(
            load(workspace, &session.id).expect("load").scope,
            SessionScope::Project
        );
    }

    #[test]
    fn title_is_truncated() {
        let long = "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十";
        assert!(make_title(long).ends_with('…'));
        assert_eq!(make_title("  "), "新会话");
    }

    #[test]
    fn path_traversal_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert!(load(directory.path(), "../escape").is_err());
    }
}
