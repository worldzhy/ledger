//! Conversation shell types shared with the interface (ADR-007, ADR-008).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::tools::{ApprovalRequest, ToolCallRecord, ToolResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

/// A tool call requested by the model, with raw JSON arguments.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolCall {
    pub id: String,
    pub tool: String,
    pub arguments: String,
}

/// Where a conversation lives. Project sessions share the active project
/// workspace; every session belongs to exactly one project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionScope {
    #[default]
    Project,
}

/// One persisted message of a conversation.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: ChatRole,
    pub created_at: String,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ModelToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_result: Option<ToolResult>,
}

/// Full transcript of one conversation.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSession {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub scope: SessionScope,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<ChatMessage>,
}

/// Compact entry for the session list.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub scope: SessionScope,
    #[serde(default)]
    pub pinned: bool,
    pub updated_at: String,
    pub message_count: u64,
}

/// Structure statistics for one PDF or Word document (ADR-008 L2).
///
/// Only counts are recorded; the document text never enters the context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSummary {
    pub pages: Option<u64>,
    pub paragraphs: Option<u64>,
    pub characters: Option<u64>,
    pub headings: Option<u64>,
    pub tables: Option<u64>,
    pub images: Option<u64>,
}

/// One file's contribution to a model request (ADR-008 decision four).
///
/// Records composition, never the sampled values themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextFileDetail {
    pub path: String,
    /// Layers this file contributed, e.g. `L1+L2` or `L1+L2+L3`.
    pub layers: String,
    pub columns: u64,
    pub rows: u64,
    pub sampled_rows: u64,
    pub sampled_columns: Vec<String>,
    /// Whitelisted columns withheld because their values matched a sensitive
    /// pattern. Only names are recorded, never values.
    #[serde(default)]
    pub sensitive_columns: Vec<String>,
    /// Estimated tokens this file's entry and sample contributed.
    #[serde(default)]
    pub estimated_tokens: u64,
    /// L2 document statistics; absent for tabular files.
    #[serde(default)]
    pub document: Option<DocumentSummary>,
}

/// One line of `context.jsonl`: what was actually sent to a model (ADR-008).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextRecord {
    pub endpoint: String,
    pub model: String,
    /// Layers included, e.g. `L0+L1+L2` or `L0+L4（显式 model.infer）`.
    pub layers: String,
    pub files: u64,
    pub bytes: u64,
    pub hash: String,
    pub rules_version: String,
    pub recorded_at: String,
    pub session_id: String,
    pub run_id: Option<String>,
    /// Per-file composition; empty when the caller only logs totals.
    #[serde(default)]
    pub details: Vec<ContextFileDetail>,
    /// Estimated tokens of the context that was actually sent.
    #[serde(default)]
    pub estimated_tokens: u64,
    /// Budget applied to this call; absent when it was unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// Files discovered but not listed because the budget ran out.
    #[serde(default)]
    pub trimmed_files: u64,
    /// Files kept with fewer details than their full L2 entry.
    #[serde(default)]
    pub compressed_files: u64,
}

/// Event kind pushed to the interface while a turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentEventKind {
    TurnStarted,
    Delta,
    Message,
    Approval,
    ToolFinished,
    TurnFinished,
    Failed,
}

/// Flat event envelope; only the fields relevant to `kind` are set.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentEvent {
    pub kind: AgentEventKind,
    pub session_id: String,
    pub message_id: Option<String>,
    pub text: Option<String>,
    pub message: Option<ChatMessage>,
    pub approval: Option<ApprovalRequest>,
    pub record: Option<ToolCallRecord>,
    pub error: Option<String>,
}

impl AgentEvent {
    pub fn turn_started(session_id: &str, message_id: &str) -> Self {
        Self {
            kind: AgentEventKind::TurnStarted,
            session_id: session_id.to_string(),
            message_id: Some(message_id.to_string()),
            text: None,
            message: None,
            approval: None,
            record: None,
            error: None,
        }
    }

    pub fn delta(session_id: &str, message_id: &str, text: &str) -> Self {
        Self {
            kind: AgentEventKind::Delta,
            session_id: session_id.to_string(),
            message_id: Some(message_id.to_string()),
            text: Some(text.to_string()),
            message: None,
            approval: None,
            record: None,
            error: None,
        }
    }

    pub fn message(session_id: &str, message: &ChatMessage) -> Self {
        Self {
            kind: AgentEventKind::Message,
            session_id: session_id.to_string(),
            message_id: Some(message.id.clone()),
            text: None,
            message: Some(message.clone()),
            approval: None,
            record: None,
            error: None,
        }
    }

    pub fn approval(session_id: &str, request: &ApprovalRequest) -> Self {
        Self {
            kind: AgentEventKind::Approval,
            session_id: session_id.to_string(),
            message_id: None,
            text: None,
            message: None,
            approval: Some(request.clone()),
            record: None,
            error: None,
        }
    }

    pub fn tool_finished(session_id: &str, record: &ToolCallRecord) -> Self {
        Self {
            kind: AgentEventKind::ToolFinished,
            session_id: session_id.to_string(),
            message_id: None,
            text: None,
            message: None,
            approval: None,
            record: Some(record.clone()),
            error: None,
        }
    }

    pub fn turn_finished(session_id: &str) -> Self {
        Self {
            kind: AgentEventKind::TurnFinished,
            session_id: session_id.to_string(),
            message_id: None,
            text: None,
            message: None,
            approval: None,
            record: None,
            error: None,
        }
    }

    pub fn failed(session_id: &str, error: impl Into<String>) -> Self {
        Self {
            kind: AgentEventKind::Failed,
            session_id: session_id.to_string(),
            message_id: None,
            text: None,
            message: None,
            approval: None,
            record: None,
            error: Some(error.into()),
        }
    }
}
