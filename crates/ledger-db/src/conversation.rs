//! Conversation persistence (ADR-044). Session metadata, messages and model
//! tool calls share one SQLite transaction boundary.

use std::collections::HashMap;

use ledger_types::{
    ChatMessage, ConversationSession, ConversationSummary, ModelToolCall, ToolCallRecord,
    ToolResult,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::{DbError, Result};

/// Creates a session without messages. Messages must be appended incrementally.
pub async fn create(pool: &SqlitePool, session: &ConversationSession) -> Result<()> {
    if !session.messages.is_empty() {
        return Err(DbError::Other(String::from(
            "a new conversation session cannot contain messages",
        )));
    }
    sqlx::query(
        "INSERT INTO conversation_session (session_id, title, pinned, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&session.id)
    .bind(&session.title)
    .bind(session.pinned)
    .bind(&session.created_at)
    .bind(&session.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Loads one complete transcript in stable message and tool-call order.
pub async fn get(pool: &SqlitePool, session_id: &str) -> Result<Option<ConversationSession>> {
    let Some(row) = sqlx::query(
        "SELECT session_id, title, pinned, created_at, updated_at
         FROM conversation_session WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    let message_rows = sqlx::query(
        "SELECT message_id, role, created_at, content, tool_call_id, tool_name, tool_result
         FROM conversation_message WHERE session_id = ? ORDER BY ordinal",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let call_rows = sqlx::query(
        "SELECT message_id, call_id, tool, arguments
         FROM message_tool_call WHERE session_id = ? ORDER BY message_id, ordinal",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut calls_by_message: HashMap<String, Vec<ModelToolCall>> = HashMap::new();
    for row in call_rows {
        calls_by_message
            .entry(row.try_get("message_id")?)
            .or_default()
            .push(ModelToolCall {
                id: row.try_get("call_id")?,
                tool: row.try_get("tool")?,
                arguments: row.try_get("arguments")?,
            });
    }

    let mut messages = Vec::with_capacity(message_rows.len());
    for row in message_rows {
        let id: String = row.try_get("message_id")?;
        let role_text: String = row.try_get("role")?;
        let tool_result: Option<String> = row.try_get("tool_result")?;
        messages.push(ChatMessage {
            tool_calls: calls_by_message.remove(&id).unwrap_or_default(),
            id,
            role: decode_enum(&role_text, "conversation_message.role")?,
            created_at: row.try_get("created_at")?,
            content: row.try_get("content")?,
            tool_call_id: row.try_get("tool_call_id")?,
            tool_name: row.try_get("tool_name")?,
            tool_result: tool_result
                .map(|value| decode_json(&value, "conversation_message.tool_result"))
                .transpose()?,
        });
    }

    Ok(Some(ConversationSession {
        id: row.try_get("session_id")?,
        title: row.try_get("title")?,
        pinned: row.try_get::<i64, _>("pinned")? != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        messages,
    }))
}

/// Lists sessions with database-derived message counts.
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<ConversationSummary>> {
    let limit = i64::try_from(limit)
        .map_err(|_| DbError::Other(String::from("session list limit exceeds SQLite range")))?;
    let rows = sqlx::query(
        "SELECT session.session_id, session.title, session.pinned, session.updated_at,
                COUNT(message.message_id) AS message_count
         FROM conversation_session AS session
         LEFT JOIN conversation_message AS message ON message.session_id = session.session_id
         GROUP BY session.session_id
         ORDER BY session.pinned DESC, session.updated_at DESC, session.session_id
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ConversationSummary {
                id: row.try_get("session_id")?,
                title: row.try_get("title")?,
                pinned: row.try_get::<i64, _>("pinned")? != 0,
                updated_at: row.try_get("updated_at")?,
                message_count: u64::try_from(row.try_get::<i64, _>("message_count")?)
                    .map_err(|_| decode_number("message_count"))?,
            })
        })
        .collect()
}

/// Appends one message, optionally changing the title in the same transaction.
pub async fn append_message(
    pool: &SqlitePool,
    session_id: &str,
    message: &ChatMessage,
    title: Option<&str>,
) -> Result<()> {
    let mut transaction = pool.begin().await?;
    append_message_inner(&mut transaction, session_id, message, title).await?;
    transaction.commit().await?;
    Ok(())
}

/// Appends repair messages in one short transaction without rewriting history.
pub async fn append_messages(
    pool: &SqlitePool,
    session_id: &str,
    messages: &[ChatMessage],
) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    for message in messages {
        append_message_inner(&mut transaction, session_id, message, None).await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Appends a tool result message, its immutable audit record and an optional
/// permanent grant in one transaction.
pub async fn append_message_with_tool_call(
    pool: &SqlitePool,
    session_id: &str,
    message: &ChatMessage,
    record: &ToolCallRecord,
    permanent_grant: Option<&crate::PermanentGrant>,
) -> Result<()> {
    if session_id != record.session_id.as_str() {
        return Err(DbError::Other(String::from(
            "tool result message and audit record belong to different sessions",
        )));
    }
    let mut transaction = pool.begin().await?;
    append_message_inner(&mut transaction, session_id, message, None).await?;
    crate::audit::insert_in_transaction(&mut transaction, record).await?;
    if let Some(grant) = permanent_grant {
        crate::policy::insert_permanent_grant_in_transaction(&mut transaction, grant).await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Message append operation for callers that already own a transaction.
pub async fn append_message_in_transaction(
    transaction: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    message: &ChatMessage,
) -> Result<()> {
    append_message_inner(transaction, session_id, message, None).await
}

async fn append_message_inner(
    transaction: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    message: &ChatMessage,
    title: Option<&str>,
) -> Result<()> {
    let now = chrono::Utc::now().to_rfc3339();
    let updated = sqlx::query(
        "UPDATE conversation_session
         SET updated_at = ?, title = COALESCE(?, title)
         WHERE session_id = ?",
    )
    .bind(&now)
    .bind(title)
    .bind(session_id)
    .execute(&mut **transaction)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(DbError::NotFound(format!(
            "conversation session `{session_id}` not found"
        )));
    }
    let ordinal: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(ordinal), -1) + 1 FROM conversation_message WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_one(&mut **transaction)
    .await?;
    let tool_result = message
        .tool_result
        .as_ref()
        .map(encode_json::<ToolResult>)
        .transpose()?;
    sqlx::query(
        "INSERT INTO conversation_message
         (message_id, session_id, ordinal, role, created_at, content, tool_call_id, tool_name, tool_result)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&message.id)
    .bind(session_id)
    .bind(ordinal)
    .bind(encode_enum(&message.role)?)
    .bind(&message.created_at)
    .bind(&message.content)
    .bind(&message.tool_call_id)
    .bind(&message.tool_name)
    .bind(tool_result)
    .execute(&mut **transaction)
    .await?;
    for (ordinal, call) in message.tool_calls.iter().enumerate() {
        let ordinal = i64::try_from(ordinal)
            .map_err(|_| DbError::Other(String::from("too many tool calls in message")))?;
        sqlx::query(
            "INSERT INTO message_tool_call (session_id, message_id, ordinal, call_id, tool, arguments)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(&message.id)
        .bind(ordinal)
        .bind(&call.id)
        .bind(&call.tool)
        .bind(&call.arguments)
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}

/// Renames a session and returns the updated projection.
pub async fn rename(
    pool: &SqlitePool,
    session_id: &str,
    title: &str,
) -> Result<ConversationSession> {
    let result = sqlx::query(
        "UPDATE conversation_session SET title = ?, updated_at = ? WHERE session_id = ?",
    )
    .bind(title)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(session_id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(DbError::NotFound(format!(
            "conversation session `{session_id}` not found"
        )));
    }
    get(pool, session_id)
        .await?
        .ok_or_else(|| DbError::NotFound(format!("conversation session `{session_id}` not found")))
}

/// Toggles a session's pinned flag and returns the updated projection.
pub async fn toggle_pinned(pool: &SqlitePool, session_id: &str) -> Result<ConversationSession> {
    let result = sqlx::query(
        "UPDATE conversation_session SET pinned = 1 - pinned, updated_at = ? WHERE session_id = ?",
    )
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(session_id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(DbError::NotFound(format!(
            "conversation session `{session_id}` not found"
        )));
    }
    get(pool, session_id)
        .await?
        .ok_or_else(|| DbError::NotFound(format!("conversation session `{session_id}` not found")))
}

fn encode_enum<T: Serialize>(value: &T) -> Result<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(value) => Ok(value),
        _ => Err(DbError::Serde(String::from("expected enum string"))),
    }
}

fn encode_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn decode_enum<T: DeserializeOwned>(value: &str, field: &str) -> Result<T> {
    let quoted = format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    decode_json(&quoted, field)
}

fn decode_json<T: DeserializeOwned>(value: &str, field: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|error| DbError::Decode(format!("{field}: {error}")))
}

fn decode_number(field: &str) -> DbError {
    DbError::Decode(format!("{field}: negative or out-of-range integer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::ChatRole;

    fn session(id: &str) -> ConversationSession {
        ConversationSession {
            id: id.to_string(),
            title: String::from("新会话"),
            pinned: false,
            created_at: String::from("2026-12-09T00:00:00Z"),
            updated_at: String::from("2026-12-09T00:00:00Z"),
            messages: Vec::new(),
        }
    }

    fn message(id: &str, role: ChatRole) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            role,
            created_at: String::from("2026-12-09T00:00:01Z"),
            content: id.to_string(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_result: None,
        }
    }

    #[tokio::test]
    async fn transcript_round_trip_preserves_ids_order_and_tool_calls() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        create(&pool, &session("s")).await.expect("create");
        let mut assistant = message("m2", ChatRole::Assistant);
        assistant.tool_calls = vec![
            ModelToolCall {
                id: String::from("c2"),
                tool: String::from("project.read"),
                arguments: String::from("{\"path\":\"b\"}"),
            },
            ModelToolCall {
                id: String::from("c1"),
                tool: String::from("project.read"),
                arguments: String::from("{\"path\":\"a\"}"),
            },
        ];
        append_message(&pool, "s", &message("m1", ChatRole::User), Some("标题"))
            .await
            .expect("append user");
        append_message(&pool, "s", &assistant, None)
            .await
            .expect("append assistant");
        let mut tool_result = message("m3", ChatRole::Tool);
        tool_result.tool_call_id = Some(String::from("c2"));
        tool_result.tool_name = Some(String::from("project.read"));
        tool_result.tool_result = Some(ToolResult::denied("denied", 1));
        append_message(&pool, "s", &tool_result, None)
            .await
            .expect("append tool result");

        let loaded = get(&pool, "s").await.expect("get").expect("session");
        assert_eq!(loaded.title, "标题");
        assert_eq!(loaded.messages[0].id, "m1");
        assert_eq!(loaded.messages[1].id, "m2");
        assert_eq!(loaded.messages[1].tool_calls[0].id, "c2");
        assert_eq!(loaded.messages[1].tool_calls[1].id, "c1");
        assert_eq!(loaded.messages[2].id, "m3");
        assert_eq!(
            loaded.messages[2]
                .tool_result
                .as_ref()
                .map(|result| result.status),
            Some(ledger_types::ToolStatus::Denied)
        );
        let summaries = list(&pool, 10).await.expect("list");
        assert_eq!(summaries[0].message_count, 3);
        assert!(rename(&pool, "s", "改名").await.is_ok());
        assert!(toggle_pinned(&pool, "s").await.expect("pin").pinned);
        assert!(!directory
            .path()
            .join(".ledger/sessions/s/session.json")
            .exists());
    }
}
