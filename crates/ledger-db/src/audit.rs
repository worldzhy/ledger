//! Immutable tool-call and model-context audit persistence (ADR-044).

use std::collections::HashMap;

use ledger_types::{ContextFileDetail, ContextRecord, ToolCallRecord};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::{DbError, Result};

/// Appends one immutable tool-call audit record.
pub async fn insert_tool_call(pool: &SqlitePool, record: &ToolCallRecord) -> Result<()> {
    let mut transaction = pool.begin().await?;
    insert_in_transaction(&mut transaction, record).await?;
    transaction.commit().await?;
    Ok(())
}

/// Audit insert operation for callers that already own a transaction.
pub async fn insert_in_transaction(
    transaction: &mut Transaction<'_, Sqlite>,
    record: &ToolCallRecord,
) -> Result<()> {
    let message_id: Option<String> = sqlx::query_scalar(
        "SELECT message_tool_call.message_id
         FROM message_tool_call
         JOIN conversation_message
           ON conversation_message.message_id = message_tool_call.message_id
         WHERE message_tool_call.session_id = ? AND message_tool_call.call_id = ?
         ORDER BY conversation_message.ordinal LIMIT 1",
    )
    .bind(&record.session_id)
    .bind(&record.id)
    .fetch_optional(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO tool_call
         (call_id, session_id, message_id, run_id, task_run_id, tool, target, category,
          request_summary, request_hash, approval, authorization, status, bytes_in, bytes_out,
          artifact_path, artifact_hash, row_count, error_code, error_message, started_at,
          finished_at, duration_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&record.id)
    .bind(&record.session_id)
    .bind(message_id)
    .bind(&record.run_id)
    .bind(&record.task_run_id)
    .bind(&record.tool)
    .bind(&record.target)
    .bind(encode_enum(&record.category)?)
    .bind(&record.request_summary)
    .bind(&record.request_hash)
    .bind(record.approval.as_ref().map(encode_json).transpose()?)
    .bind(encode_optional_enum(record.authorization.as_ref())?)
    .bind(encode_enum(&record.status)?)
    .bind(to_i64(record.bytes_in, "bytes_in")?)
    .bind(to_i64(record.bytes_out, "bytes_out")?)
    .bind(&record.artifact_path)
    .bind(&record.artifact_hash)
    .bind(
        record
            .row_count
            .map(|value| to_i64(value, "row_count"))
            .transpose()?,
    )
    .bind(encode_optional_enum(record.error_code.as_ref())?)
    .bind(&record.error_message)
    .bind(&record.started_at)
    .bind(&record.finished_at)
    .bind(to_i64(record.duration_ms, "duration_ms")?)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Loads every project tool call, oldest first, with a deterministic tie-breaker.
pub async fn load_tool_calls(pool: &SqlitePool) -> Result<Vec<ToolCallRecord>> {
    let rows = sqlx::query(
        "SELECT call_id, session_id, run_id, task_run_id, tool, target, category, request_summary,
                request_hash, approval, authorization, status, bytes_in, bytes_out,
                artifact_path, artifact_hash, row_count, error_code, error_message,
                started_at, finished_at, duration_ms
         FROM tool_call ORDER BY started_at, call_id",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(tool_call_from_row).collect()
}

/// Loads one session's tool calls, oldest first.
pub async fn list_tool_calls(pool: &SqlitePool, session_id: &str) -> Result<Vec<ToolCallRecord>> {
    let rows = sqlx::query(
        "SELECT call_id, session_id, run_id, task_run_id, tool, target, category, request_summary,
                request_hash, approval, authorization, status, bytes_in, bytes_out,
                artifact_path, artifact_hash, row_count, error_code, error_message,
                started_at, finished_at, duration_ms
         FROM tool_call WHERE session_id = ? ORDER BY started_at, call_id",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(tool_call_from_row).collect()
}

/// Appends one context record and all per-file details atomically.
pub async fn insert_context(pool: &SqlitePool, record: &ContextRecord) -> Result<()> {
    let mut transaction = pool.begin().await?;
    insert_context_in_transaction(&mut transaction, record).await?;
    transaction.commit().await?;
    Ok(())
}

/// Context append operation for callers that already own a transaction.
pub async fn insert_context_in_transaction(
    transaction: &mut Transaction<'_, Sqlite>,
    record: &ContextRecord,
) -> Result<i64> {
    sqlx::query(
        "INSERT INTO context_record
         (session_id, run_id, endpoint, model, layers, files, bytes, hash, rules_version,
          recorded_at, estimated_tokens, token_budget, trimmed_files, compressed_files)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&record.session_id)
    .bind(&record.run_id)
    .bind(&record.endpoint)
    .bind(&record.model)
    .bind(&record.layers)
    .bind(to_i64(record.files, "files")?)
    .bind(to_i64(record.bytes, "bytes")?)
    .bind(&record.hash)
    .bind(&record.rules_version)
    .bind(&record.recorded_at)
    .bind(to_i64(record.estimated_tokens, "estimated_tokens")?)
    .bind(
        record
            .token_budget
            .map(|value| to_i64(value, "token_budget"))
            .transpose()?,
    )
    .bind(to_i64(record.trimmed_files, "trimmed_files")?)
    .bind(to_i64(record.compressed_files, "compressed_files")?)
    .execute(&mut **transaction)
    .await?;
    let context_id: i64 = sqlx::query_scalar("SELECT last_insert_rowid()")
        .fetch_one(&mut **transaction)
        .await?;
    for (ordinal, detail) in record.details.iter().enumerate() {
        let ordinal = i64::try_from(ordinal)
            .map_err(|_| DbError::Other(String::from("too many context file details")))?;
        sqlx::query(
            "INSERT INTO context_file_detail
             (context_id, ordinal, path, layers, columns, rows, sampled_rows, sampled_columns,
              sensitive_columns, estimated_tokens, document)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(context_id)
        .bind(ordinal)
        .bind(&detail.path)
        .bind(&detail.layers)
        .bind(to_i64(detail.columns, "columns")?)
        .bind(to_i64(detail.rows, "rows")?)
        .bind(to_i64(detail.sampled_rows, "sampled_rows")?)
        .bind(encode_json(&detail.sampled_columns)?)
        .bind(encode_json(&detail.sensitive_columns)?)
        .bind(to_i64(detail.estimated_tokens, "estimated_tokens")?)
        .bind(detail.document.as_ref().map(encode_json).transpose()?)
        .execute(&mut **transaction)
        .await?;
    }
    Ok(context_id)
}

/// Loads one session's context audit records and details in recording order.
pub async fn list_contexts(pool: &SqlitePool, session_id: &str) -> Result<Vec<ContextRecord>> {
    let rows = sqlx::query(
        "SELECT context_id, session_id, run_id, endpoint, model, layers, files, bytes, hash,
                rules_version, recorded_at, estimated_tokens, token_budget, trimmed_files,
                compressed_files
         FROM context_record WHERE session_id = ? ORDER BY context_id",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let detail_rows = sqlx::query(
        "SELECT detail.context_id, detail.path, detail.layers, detail.columns, detail.rows,
                detail.sampled_rows, detail.sampled_columns, detail.sensitive_columns,
                detail.estimated_tokens, detail.document
         FROM context_file_detail AS detail
         JOIN context_record AS record ON record.context_id = detail.context_id
         WHERE record.session_id = ? ORDER BY detail.context_id, detail.ordinal",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut details_by_context: HashMap<i64, Vec<ContextFileDetail>> = HashMap::new();
    for row in detail_rows {
        let sampled_columns: String = row.try_get("sampled_columns")?;
        let sensitive_columns: String = row.try_get("sensitive_columns")?;
        let document: Option<String> = row.try_get("document")?;
        details_by_context
            .entry(row.try_get("context_id")?)
            .or_default()
            .push(ContextFileDetail {
                path: row.try_get("path")?,
                layers: row.try_get("layers")?,
                columns: from_i64(row.try_get("columns")?, "columns")?,
                rows: from_i64(row.try_get("rows")?, "rows")?,
                sampled_rows: from_i64(row.try_get("sampled_rows")?, "sampled_rows")?,
                sampled_columns: decode_json(&sampled_columns, "sampled_columns")?,
                sensitive_columns: decode_json(&sensitive_columns, "sensitive_columns")?,
                estimated_tokens: from_i64(row.try_get("estimated_tokens")?, "estimated_tokens")?,
                document: document
                    .map(|value| decode_json(&value, "document"))
                    .transpose()?,
            });
    }

    rows.into_iter()
        .map(|row| {
            let context_id = row.try_get("context_id")?;
            let token_budget: Option<i64> = row.try_get("token_budget")?;
            Ok(ContextRecord {
                endpoint: row.try_get("endpoint")?,
                model: row.try_get("model")?,
                layers: row.try_get("layers")?,
                files: from_i64(row.try_get("files")?, "files")?,
                bytes: from_i64(row.try_get("bytes")?, "bytes")?,
                hash: row.try_get("hash")?,
                rules_version: row.try_get("rules_version")?,
                recorded_at: row.try_get("recorded_at")?,
                session_id: row.try_get("session_id")?,
                run_id: row.try_get("run_id")?,
                details: details_by_context.remove(&context_id).unwrap_or_default(),
                estimated_tokens: from_i64(row.try_get("estimated_tokens")?, "estimated_tokens")?,
                token_budget: token_budget
                    .map(|value| from_i64(value, "token_budget"))
                    .transpose()?,
                trimmed_files: from_i64(row.try_get("trimmed_files")?, "trimmed_files")?,
                compressed_files: from_i64(row.try_get("compressed_files")?, "compressed_files")?,
            })
        })
        .collect()
}

fn tool_call_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ToolCallRecord> {
    let category: String = row.try_get("category")?;
    let approval: Option<String> = row.try_get("approval")?;
    let authorization: Option<String> = row.try_get("authorization")?;
    let status: String = row.try_get("status")?;
    let row_count: Option<i64> = row.try_get("row_count")?;
    let error_code: Option<String> = row.try_get("error_code")?;
    Ok(ToolCallRecord {
        id: row.try_get("call_id")?,
        tool: row.try_get("tool")?,
        target: row.try_get("target")?,
        category: decode_enum(&category, "tool_call.category")?,
        request_summary: row.try_get("request_summary")?,
        request_hash: row.try_get("request_hash")?,
        approval: approval
            .map(|value| decode_json(&value, "tool_call.approval"))
            .transpose()?,
        authorization: authorization
            .map(|value| decode_enum(&value, "tool_call.authorization"))
            .transpose()?,
        status: decode_enum(&status, "tool_call.status")?,
        bytes_in: from_i64(row.try_get("bytes_in")?, "bytes_in")?,
        bytes_out: from_i64(row.try_get("bytes_out")?, "bytes_out")?,
        artifact_path: row.try_get("artifact_path")?,
        artifact_hash: row.try_get("artifact_hash")?,
        row_count: row_count
            .map(|value| from_i64(value, "row_count"))
            .transpose()?,
        error_code: error_code
            .map(|value| decode_enum(&value, "tool_call.error_code"))
            .transpose()?,
        error_message: row.try_get("error_message")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        duration_ms: from_i64(row.try_get("duration_ms")?, "duration_ms")?,
        session_id: row.try_get("session_id")?,
        run_id: row.try_get("run_id")?,
        task_run_id: row.try_get("task_run_id")?,
    })
}

fn encode_enum<T: Serialize>(value: &T) -> Result<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(value) => Ok(value),
        _ => Err(DbError::Serde(String::from("expected enum string"))),
    }
}

fn encode_optional_enum<T: Serialize>(value: Option<&T>) -> Result<Option<String>> {
    value.map(encode_enum).transpose()
}

fn encode_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn decode_enum<T: DeserializeOwned>(value: &str, field: &str) -> Result<T> {
    decode_json(&serde_json::to_string(value)?, field)
}

fn decode_json<T: DeserializeOwned>(value: &str, field: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|error| DbError::Decode(format!("{field}: {error}")))
}

fn to_i64(value: u64, field: &str) -> Result<i64> {
    i64::try_from(value).map_err(|_| DbError::Other(format!("{field} exceeds SQLite range")))
}

fn from_i64(value: i64, field: &str) -> Result<u64> {
    u64::try_from(value)
        .map_err(|_| DbError::Decode(format!("{field}: negative or out-of-range integer")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        ApprovalAction, ApprovalDecision, AuthorizationSource, ChatRole, ConversationSession,
        PolicyGrant, ToolCategory, ToolStatus,
    };

    fn session(id: &str) -> ConversationSession {
        ConversationSession {
            id: id.to_string(),
            title: id.to_string(),
            pinned: false,
            created_at: String::from("2026-12-09T00:00:00Z"),
            updated_at: String::from("2026-12-09T00:00:00Z"),
            messages: Vec::new(),
        }
    }

    fn sample(id: &str, session_id: &str, started_at: &str) -> ToolCallRecord {
        ToolCallRecord {
            id: id.to_string(),
            tool: String::from("connection.preview"),
            target: String::from("erp"),
            category: ToolCategory::InboundRead,
            request_summary: String::from("select 1"),
            request_hash: String::from("abc"),
            approval: Some(ApprovalDecision {
                action: ApprovalAction::AllowOnce,
                decided_at: String::from("now"),
            }),
            authorization: Some(AuthorizationSource::RunOnce),
            status: ToolStatus::Succeeded,
            bytes_in: 0,
            bytes_out: 12,
            artifact_path: None,
            artifact_hash: None,
            row_count: Some(1),
            error_code: None,
            error_message: None,
            started_at: started_at.to_string(),
            finished_at: String::from("2026-12-09T00:00:02Z"),
            duration_ms: 1,
            session_id: session_id.to_string(),
            run_id: Some(String::from("run-1")),
            task_run_id: Some(String::from("task-run-1")),
        }
    }

    fn tool_grant(target: &str) -> crate::PermanentGrant {
        crate::PermanentGrant::Tool(PolicyGrant {
            tool: String::from("connection.preview"),
            target: target.to_string(),
            category: ToolCategory::InboundRead,
            created_at: String::from("2026-12-09T00:00:00Z"),
        })
    }

    fn result_message(id: &str, call_id: &str) -> ledger_types::ChatMessage {
        ledger_types::ChatMessage {
            id: id.to_string(),
            role: ChatRole::Tool,
            created_at: String::from("2026-12-09T00:00:01Z"),
            content: String::from("{}"),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
            tool_name: Some(String::from("connection.preview")),
            tool_result: None,
        }
    }

    #[tokio::test]
    async fn tool_calls_and_context_details_round_trip() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        for id in ["a", "b"] {
            crate::conversation::create(&pool, &session(id))
                .await
                .expect("create");
        }
        insert_tool_call(&pool, &sample("call-a", "a", "2026-11-23T00:00:02Z"))
            .await
            .expect("insert a");
        insert_tool_call(&pool, &sample("call-b", "b", "2026-11-23T00:00:01Z"))
            .await
            .expect("insert b");
        let calls = load_tool_calls(&pool).await.expect("load");
        assert_eq!(calls[0].id, "call-b");
        assert_eq!(calls[1].session_id, "a");
        assert_eq!(calls[1].category, ToolCategory::InboundRead);
        assert_eq!(calls[1].row_count, Some(1));
        assert_eq!(calls[1].run_id.as_deref(), Some("run-1"));
        assert_eq!(calls[1].task_run_id.as_deref(), Some("task-run-1"));

        let context = ContextRecord {
            endpoint: String::from("local"),
            model: String::from("model"),
            layers: String::from("L1"),
            files: 1,
            bytes: 100,
            hash: String::from("hash"),
            rules_version: String::from("v1"),
            recorded_at: String::from("2026-12-09T00:00:00Z"),
            session_id: String::from("a"),
            run_id: None,
            details: vec![ContextFileDetail {
                path: String::from("data.csv"),
                layers: String::from("L1"),
                columns: 2,
                rows: 10,
                sampled_rows: 1,
                sampled_columns: vec![String::from("id")],
                sensitive_columns: vec![String::from("email")],
                estimated_tokens: 20,
                document: None,
            }],
            estimated_tokens: 20,
            token_budget: Some(1000),
            trimmed_files: 2,
            compressed_files: 3,
        };
        insert_context(&pool, &context).await.expect("context");
        let contexts = list_contexts(&pool, "a").await.expect("contexts");
        assert_eq!(contexts.len(), 1);
        assert_eq!(contexts[0].details[0].sampled_columns, ["id"]);
        assert_eq!(contexts[0].details[0].sensitive_columns, ["email"]);
        assert_eq!(contexts[0].token_budget, Some(1000));
        assert!(!directory
            .path()
            .join(".ledger/sessions/a/tool-calls.jsonl")
            .exists());
        assert!(!directory
            .path()
            .join(".ledger/sessions/a/context.jsonl")
            .exists());
    }

    #[tokio::test]
    async fn tool_message_and_audit_commit_or_roll_back_together() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        crate::conversation::create(&pool, &session("s"))
            .await
            .expect("create");
        let record = sample("call", "s", "2026-12-09T00:00:00Z");
        insert_tool_call(&pool, &record).await.expect("seed audit");
        let message = ledger_types::ChatMessage {
            id: String::from("result"),
            role: ChatRole::Tool,
            created_at: String::from("2026-12-09T00:00:01Z"),
            content: String::from("{}"),
            tool_calls: Vec::new(),
            tool_call_id: Some(String::from("call")),
            tool_name: Some(String::from("connection.preview")),
            tool_result: None,
        };
        let grant = tool_grant("rolled-back");
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &message,
            &record,
            Some(&grant),
        )
        .await
        .expect_err("duplicate audit must fail");
        let loaded = crate::conversation::get(&pool, "s")
            .await
            .expect("get")
            .expect("session");
        assert!(loaded.messages.is_empty(), "message must roll back");
        assert!(
            crate::load_policy(&pool)
                .await
                .expect("policy")
                .grants
                .is_empty(),
            "grant must roll back with the failed audit"
        );

        let mut assistant = ledger_types::ChatMessage {
            id: String::from("assistant"),
            role: ChatRole::Assistant,
            created_at: String::from("2026-12-09T00:00:01Z"),
            content: String::new(),
            tool_calls: vec![ledger_types::ModelToolCall {
                id: String::from("call-2"),
                tool: String::from("connection.preview"),
                arguments: String::from("{}"),
            }],
            tool_call_id: None,
            tool_name: None,
            tool_result: None,
        };
        crate::conversation::append_message(&pool, "s", &assistant, None)
            .await
            .expect("assistant");
        assistant.id = String::from("result-2");
        assistant.role = ChatRole::Tool;
        assistant.tool_calls.clear();
        assistant.tool_call_id = Some(String::from("call-2"));
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &assistant,
            &sample("call-2", "s", "2026-12-09T00:00:01Z"),
            None,
        )
        .await
        .expect("atomic message and audit");
        let linked_message: String =
            sqlx::query_scalar("SELECT message_id FROM tool_call WHERE call_id = 'call-2'")
                .fetch_one(&pool)
                .await
                .expect("audit link");
        assert_eq!(linked_message, "assistant");
    }

    #[tokio::test]
    async fn permanent_grant_message_and_audit_are_visible_together() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        crate::conversation::create(&pool, &session("s"))
            .await
            .expect("create");
        let grant = tool_grant("committed");
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &result_message("permanent-result", "permanent-call"),
            &sample("permanent-call", "s", "2026-12-09T00:00:00Z"),
            Some(&grant),
        )
        .await
        .expect("commit grant, message and audit");

        let policy = crate::load_policy(&pool).await.expect("policy");
        assert_eq!(policy.grants.len(), 1);
        assert_eq!(policy.grants[0].target, "committed");
        let session = crate::conversation::get(&pool, "s")
            .await
            .expect("get")
            .expect("session");
        assert_eq!(session.messages.len(), 1);
        assert_eq!(session.messages[0].id, "permanent-result");
        let calls = list_tool_calls(&pool, "s").await.expect("calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "permanent-call");

        // AllowOnce has no PermanentGrant and must not create a policy row.
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &result_message("once-result", "once-call"),
            &sample("once-call", "s", "2026-12-09T00:00:02Z"),
            None,
        )
        .await
        .expect("one-time call");
        assert_eq!(
            crate::load_policy(&pool)
                .await
                .expect("policy after once")
                .grants
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn connection_grant_commits_with_message_and_audit() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        crate::conversation::create(&pool, &session("s"))
            .await
            .expect("create");
        let connection = ledger_types::Connection {
            connection_id: String::from("conn-1"),
            label: String::from("database"),
            kind: ledger_types::ConnectionKind::Sqlite,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: ledger_types::ConnectionTransport::Direct,
        };
        crate::upsert_connection(
            &pool,
            &crate::ConnectionRow::from_connection(&connection).expect("connection row"),
        )
        .await
        .expect("connection");
        let grant = crate::PermanentGrant::Connection(ledger_types::ConnectionGrant {
            connection_id: String::from("conn-1"),
            resource: String::from("orders"),
            action: ledger_types::PolicyAction::Read,
            fingerprint: String::from("fingerprint"),
            created_at: String::from("2026-12-09T00:00:00Z"),
        });
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &result_message("connection-result", "connection-call"),
            &sample("connection-call", "s", "2026-12-09T00:00:00Z"),
            Some(&grant),
        )
        .await
        .expect("commit connection grant, message and audit");

        let policy = crate::load_policy(&pool).await.expect("policy");
        assert!(policy.grants.is_empty());
        assert_eq!(policy.connection_grants.len(), 1);
        assert_eq!(policy.connection_grants[0].resource, "orders");
        assert_eq!(list_tool_calls(&pool, "s").await.expect("calls").len(), 1);
        assert_eq!(
            crate::conversation::get(&pool, "s")
                .await
                .expect("get")
                .expect("session")
                .messages
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn message_failure_rolls_back_permanent_grant_and_audit() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        crate::conversation::create(&pool, &session("s"))
            .await
            .expect("create");
        crate::conversation::append_message(
            &pool,
            "s",
            &result_message("duplicate", "existing-call"),
            None,
        )
        .await
        .expect("existing message");
        let grant = tool_grant("message-rollback");
        crate::conversation::append_message_with_tool_call(
            &pool,
            "s",
            &result_message("duplicate", "new-call"),
            &sample("new-call", "s", "2026-12-09T00:00:00Z"),
            Some(&grant),
        )
        .await
        .expect_err("duplicate message must fail");

        assert!(crate::load_policy(&pool)
            .await
            .expect("policy")
            .grants
            .is_empty());
        assert!(list_tool_calls(&pool, "s").await.expect("calls").is_empty());
        assert_eq!(
            crate::conversation::get(&pool, "s")
                .await
                .expect("get")
                .expect("session")
                .messages
                .len(),
            1
        );
    }
}
