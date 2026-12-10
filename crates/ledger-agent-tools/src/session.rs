use std::path::{Path, PathBuf};

use ledger_types::{ChatMessage, ChatRole, ConversationSession, ConversationSummary};

use crate::error::ToolError;
use ledger_workspace::store;

/// Session artifact directory. Transcript state lives only in `ledger.db`.
pub fn dir(project_dir: &Path, id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(id)?;
    Ok(store::sessions_dir(project_dir).join(id))
}

pub async fn create(project_dir: &Path) -> Result<ConversationSession, ToolError> {
    let id = store::new_id();
    create_with_id(project_dir, &id).await
}

async fn create_with_id(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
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
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::create_conversation_session(&pool, &session)
        .await
        .map_err(db_error)?;
    Ok(session)
}

pub async fn load(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    store::validate_id(id)?;
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::get_conversation_session(&pool, id)
        .await
        .map_err(db_error)?
        .ok_or_else(|| ToolError::InvalidRequest(format!("session `{id}` not found")))
}

pub async fn list(project_dir: &Path, limit: usize) -> Result<Vec<ConversationSummary>, ToolError> {
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::list_conversation_sessions(&pool, limit)
        .await
        .map_err(db_error)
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

/// Updates the in-memory projection returned by the runtime. Persistence is an
/// independent incremental repository operation, never a whole-session save.
pub fn append(session: &mut ConversationSession, message: ChatMessage) {
    session.messages.push(message);
    session.updated_at = store::now();
}

pub fn session_dir(project_dir: &Path, id: &str) -> Result<PathBuf, ToolError> {
    dir(project_dir, id)
}

pub async fn rename(
    project_dir: &Path,
    id: &str,
    title: String,
) -> Result<ConversationSession, ToolError> {
    store::validate_id(id)?;
    let mut title = title.trim().to_string();
    if title.is_empty() {
        title = String::from("(空会话)");
    }
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::rename_conversation_session(&pool, id, &title)
        .await
        .map_err(db_error)
}

pub async fn toggle_pinned(project_dir: &Path, id: &str) -> Result<ConversationSession, ToolError> {
    store::validate_id(id)?;
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::toggle_conversation_session_pinned(&pool, id)
        .await
        .map_err(db_error)
}

fn db_error(error: ledger_db::DbError) -> ToolError {
    ToolError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_load_list_round_trip_uses_only_sqlite_for_transcript_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let session = create(project_dir).await.expect("create");
        let pool = ledger_db::open(project_dir).await.expect("open");
        let message = new_message(ChatRole::User, "分析销售数据");
        ledger_db::append_conversation_message(&pool, &session.id, &message, Some("分析销售数据"))
            .await
            .expect("append");

        let loaded = load(project_dir, &session.id).await.expect("load");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.title, "分析销售数据");
        assert_eq!(loaded.messages[0].id, message.id);

        let summaries = list(project_dir, 10).await.expect("list");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, session.id);
        assert_eq!(summaries[0].message_count, 1);
        assert!(!dir(project_dir, &session.id)
            .expect("dir")
            .join("session.json")
            .exists());
    }

    #[test]
    fn title_is_truncated() {
        let long = "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十";
        assert!(make_title(long).ends_with('…'));
        assert_eq!(make_title("  "), "新会话");
    }

    #[tokio::test]
    async fn path_traversal_is_rejected() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert!(load(directory.path(), "../escape").await.is_err());
    }
}
