use std::path::{Path, PathBuf};

use ledger_types::{ChatMessage, ChatRole, ConversationSession, ConversationSummary};

use crate::error::ToolError;
use ledger_workspace::store;

pub const SESSION_FILE: &str = "session.json";

pub fn dir(project_dir: &Path, id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(id)?;
    Ok(store::sessions_dir(project_dir).join(id))
}

pub fn create(project_dir: &Path) -> Result<ConversationSession, ToolError> {
    let id = store::new_id();
    create_with_id(project_dir, &id)
}

fn create_with_id(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    let now = store::now();
    let session = ConversationSession {
        id: id.to_string(),
        title: String::from("新会话"),
        pinned: false,
        created_at: now.clone(),
        updated_at: now,
        messages: Vec::new(),
    };
    store::ensure_dir(&dir(project_dir, id)?)?;
    save(project_dir, &session)?;
    Ok(session)
}

pub fn load(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    let path = dir(project_dir, id)?.join(SESSION_FILE);
    if !path.is_file() {
        return Err(ToolError::InvalidRequest(format!(
            "session `{id}` not found"
        )));
    }
    Ok(store::read_json_required(&path)?)
}

pub fn save(project_dir: &Path, session: &ConversationSession) -> Result<(), ToolError> {
    let path = dir(project_dir, &session.id)?.join(SESSION_FILE);
    Ok(store::write_json(&path, session)?)
}

pub fn list(project_dir: &Path, limit: usize) -> Result<Vec<ConversationSummary>, ToolError> {
    summarize_dir(&store::sessions_dir(project_dir), limit)
}

fn summarize_dir(directory: &Path, limit: usize) -> Result<Vec<ConversationSummary>, ToolError> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    for entry in std::fs::read_dir(directory)? {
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
        pinned: session.pinned,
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

pub fn session_dir(project_dir: &Path, id: &str) -> Result<PathBuf, ToolError> {
    dir(project_dir, id)
}

pub fn rename(
    project_dir: &Path,
    id: &str,
    title: String,
) -> Result<ConversationSession, ToolError> {
    let mut session = load(project_dir, id)?;
    session.title = title.trim().to_string();
    if session.title.is_empty() {
        session.title = String::from("(空会话)");
    }
    session.updated_at = store::now();
    save(project_dir, &session)?;
    Ok(session)
}

pub fn toggle_pinned(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    let mut session = load(project_dir, id)?;
    session.pinned = !session.pinned;
    session.updated_at = store::now();
    save(project_dir, &session)?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_load_list_round_trip() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let mut session = create(project_dir).expect("create");
        append(&mut session, new_message(ChatRole::User, "分析销售数据"));
        session.title = make_title("分析销售数据");
        save(project_dir, &session).expect("save");

        let loaded = load(project_dir, &session.id).expect("load");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.title, "分析销售数据");

        let summaries = list(project_dir, 10).expect("list");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, session.id);
    }

    /// Sessions written before the scratch scope was removed still carry a
    /// `scope` key; loading them must ignore it instead of failing.
    #[test]
    fn legacy_sessions_with_a_scope_key_still_load() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let session = create(project_dir).expect("create");
        let path = dir(project_dir, &session.id)
            .expect("dir")
            .join(SESSION_FILE);
        let legacy = serde_json::json!({
            "id": session.id,
            "title": "旧会话",
            "scope": "project",
            "createdAt": session.created_at,
            "updatedAt": session.updated_at,
            "messages": [],
        });
        std::fs::write(&path, serde_json::to_string(&legacy).expect("json")).expect("write");

        let loaded = load(project_dir, &session.id).expect("load");
        assert_eq!(loaded.title, "旧会话");
        assert!(loaded.messages.is_empty());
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
