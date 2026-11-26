//! Types for host-side external tools, approvals and audit (ADR-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Version of the host-side tool request/response contract (ADR-007).
pub const TOOL_PROTOCOL: &str = "1";

/// Direction of a tool call across the workspace boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolCategory {
    /// Reading from an external system into the workspace.
    InboundRead,
    /// Writing to an external system or sending data out.
    OutboundWrite,
    /// Reading a file that already lives in the workspace.
    LocalRead,
    /// Creating or changing a file inside the workspace.
    LocalWrite,
    /// Running code inside the workspace container.
    Execute,
}

impl ToolCategory {
    pub fn label(self) -> &'static str {
        match self {
            ToolCategory::InboundRead => "入站读取",
            ToolCategory::OutboundWrite => "出站写入",
            ToolCategory::LocalRead => "本地读取",
            ToolCategory::LocalWrite => "本地写入",
            ToolCategory::Execute => "容器执行",
        }
    }
}

/// Lifecycle of one tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    PendingApproval,
    Running,
    Succeeded,
    Failed,
    Denied,
}

/// What the user chose on an approval card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalAction {
    AllowOnce,
    AllowProject,
    Deny,
}

/// Where the authorization for a tool call came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AuthorizationSource {
    RunOnce,
    ProjectPolicy,
    Denied,
}

/// The four mandatory pieces of an approval card (ADR-004).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    /// Identifier shared with the tool call record.
    pub id: String,
    pub tool: String,
    /// External system, address or endpoint the call targets.
    pub target: String,
    pub category: ToolCategory,
    /// What is about to happen.
    pub summary: String,
    /// Scope of the impact.
    pub impact: String,
    /// Whether the action can be undone.
    pub reversible: bool,
    /// Fields or redacted samples shown to the user before sending.
    pub fields: Vec<String>,
    /// False for actions that must be confirmed every single time.
    pub permanent_allowed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecision {
    pub action: ApprovalAction,
    pub decided_at: String,
}

impl ApprovalDecision {
    pub fn is_allowed(&self) -> bool {
        !matches!(self.action, ApprovalAction::Deny)
    }

    pub fn source(&self) -> AuthorizationSource {
        match self.action {
            ApprovalAction::AllowOnce => AuthorizationSource::RunOnce,
            ApprovalAction::AllowProject => AuthorizationSource::ProjectPolicy,
            ApprovalAction::Deny => AuthorizationSource::Denied,
        }
    }
}

/// One column of a tabular tool result.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub kind: String,
}

/// Compact view of one container run, safe to feed back to the model.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunObservation {
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub artifacts: Vec<crate::types::Artifact>,
    /// `None` when checks were not evaluated: no check list, or no artifacts
    /// to reconcile.
    pub verification_passed: Option<bool>,
    /// False when the run produced no artifacts and checks were skipped.
    pub verification_applicable: bool,
    pub stdout_path: String,
    pub stderr_path: String,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

/// Structured result of one tool call.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub protocol: String,
    pub status: ToolStatus,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    /// Workspace-relative path of the produced file.
    pub artifact_path: Option<String>,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub content_hash: Option<String>,
    pub row_count: Option<u64>,
    pub columns: Vec<ColumnInfo>,
    pub truncated: bool,
    /// HTTP status code for `data.fetch`.
    pub status_code: Option<u16>,
    /// Bounded text returned to the model for small workspace reads.
    #[serde(default)]
    pub text: Option<String>,
    /// Present when the call ran code in the workspace container.
    #[serde(default)]
    pub run: Option<RunObservation>,
    pub duration_ms: u64,
}

impl ToolResult {
    pub fn failed(code: &str, message: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            protocol: String::from(TOOL_PROTOCOL),
            status: ToolStatus::Failed,
            error_code: Some(code.to_string()),
            error_message: Some(message.into()),
            artifact_path: None,
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: None,
            run: None,
            duration_ms,
        }
    }

    pub fn denied(message: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            status: ToolStatus::Denied,
            error_code: Some(String::from("DENIED")),
            error_message: Some(message.into()),
            ..Self::failed("DENIED", String::new(), duration_ms)
        }
    }
}

/// One line of `tool-calls.jsonl` (ADR-007 decision four).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRecord {
    pub id: String,
    pub tool: String,
    pub target: String,
    pub category: ToolCategory,
    /// Redacted request summary.
    pub request_summary: String,
    /// Hash of the full request, secrets excluded.
    pub request_hash: String,
    pub approval: Option<ApprovalDecision>,
    pub authorization: Option<AuthorizationSource>,
    pub status: ToolStatus,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub artifact_path: Option<String>,
    pub artifact_hash: Option<String>,
    pub row_count: Option<u64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub session_id: String,
    /// Set when the call is triggered by a run instead of a conversation.
    pub run_id: Option<String>,
}
