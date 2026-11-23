use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::{ChatMessage, ChatRole, ConversationSession, ConversationSummary};

use crate::error::ToolError;
use crate::store;

pub const SESSION_FILE: &str = "session.json";

pub fn dir(workspace: &Path, id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(id)?;
    Ok(store::sessions_dir(workspace).join(id))
}

pub fn create(workspace: &Path) -> Result<ConversationSession, ToolError> {
    let id = store::new_id();
    let now = store::now();
    let session = ConversationSession {
        id: id.clone(),
        title: String::from("新会话"),
        created_at: now.clone(),
        updated_at: now,
        messages: Vec::new(),
    };
    store::ensure_dir(&dir(workspace, &id)?)?;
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
    let directory = store::sessions_dir(workspace);
    if !directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path().join(SESSION_FILE);
        let session: ConversationSession = match store::read_json_required(&path) {
            Ok(session) => session,
            Err(_) => continue,
        };
        summaries.push(ConversationSummary {
            id: session.id,
            title: session.title,
            updated_at: session.updated_at,
            message_count: session.messages.len() as u64,
        });
    }
    summaries.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    summaries.truncate(limit);
    Ok(summaries)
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
        let mut session = create(workspace).expect("create");
        append(&mut session, new_message(ChatRole::User, "分析销售数据"));
        session.title = make_title("分析销售数据");
        save(workspace, &session).expect("save");

        let loaded = load(workspace, &session.id).expect("load");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.title, "分析销售数据");

        let summaries = list(workspace, 10).expect("list");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, session.id);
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
