//! Types for host-side external tools, approvals and audit (ADR-007).

use ledger_error_codes::ErrorCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::data::{DeliverPlan, DataSetRef};

/// Version of the host-side tool request/response contract (ADR-007).
pub const TOOL_PROTOCOL: &str = "1";

/// Direction of a tool call across the workspace boundary.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    PendingApproval,
    Running,
    Succeeded,
    Failed,
    Denied,
}

/// What the user chose on an approval card.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalAction {
    AllowOnce,
    AllowProject,
    Deny,
}

/// Where the authorization for a tool call came from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum AuthorizationSource {
    RunOnce,
    ProjectPolicy,
    Denied,
}

/// The four mandatory pieces of an approval card (ADR-004).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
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
    /// The logical deliver plan carried by a `data.deliver` dry-run
    /// (ADR-019 decision four). The approval card edits it in place and
    /// re-runs dry-run before execute. `None` for every other tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_plan: Option<DeliverPlan>,
    /// The source batch the deliver plan writes back from (ADR-031). The
    /// approval card needs this to re-run dry-run with the edited plan;
    /// `None` for every other tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_source: Option<DataSetRef>,
    /// The task_run id the dry-run persisted in ledger.db (ADR-029 2026-12-01).
    /// The approval card passes it back on approve so execute can replay the
    /// same row. `None` for every other tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_task_run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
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
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub kind: String,
}

/// Compact view of one container run, safe to feed back to the model.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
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
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub protocol: String,
    pub status: ToolStatus,
    pub error_code: Option<ErrorCode>,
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
    pub fn failed(code: ErrorCode, message: impl Into<String>, duration_ms: u64) -> Self {
        Self {
            protocol: String::from(TOOL_PROTOCOL),
            status: ToolStatus::Failed,
            error_code: Some(code),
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
            error_code: Some(ErrorCode::Denied),
            error_message: Some(message.into()),
            ..Self::failed(ErrorCode::Denied, String::new(), duration_ms)
        }
    }
}

/// One line of `tool-calls.jsonl` (ADR-007 decision four).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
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
    pub error_code: Option<ErrorCode>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub session_id: String,
    /// Set when the call is triggered by a run instead of a conversation.
    pub run_id: Option<String>,
}

impl ToolCallRecord {
    /// Starts an audit line for a call whose request and outcome are not known
    /// yet. `request`, `authorized` and one of `settle` / `closed` finish it.
    pub fn start(
        id: &str,
        tool: &str,
        target: &str,
        category: ToolCategory,
        session_id: &str,
        started_at: &str,
    ) -> Self {
        Self {
            id: id.to_string(),
            tool: tool.to_string(),
            target: target.to_string(),
            category,
            request_summary: String::new(),
            request_hash: String::new(),
            approval: None,
            authorization: None,
            status: ToolStatus::PendingApproval,
            bytes_in: 0,
            bytes_out: 0,
            artifact_path: None,
            artifact_hash: None,
            row_count: None,
            error_code: None,
            error_message: None,
            started_at: started_at.to_string(),
            finished_at: String::new(),
            duration_ms: 0,
            session_id: session_id.to_string(),
            run_id: None,
        }
    }

    /// Records the redacted request summary and its secret-free hash.
    pub fn request(mut self, summary: impl AsRef<str>, hash: impl AsRef<str>) -> Self {
        self.request_summary = summary.as_ref().to_string();
        self.request_hash = hash.as_ref().to_string();
        self
    }

    /// Records the approval decision, if any, and where authorization came from.
    pub fn authorized(
        mut self,
        approval: Option<ApprovalDecision>,
        source: Option<AuthorizationSource>,
    ) -> Self {
        self.approval = approval;
        self.authorization = source;
        self
    }

    /// Copies the outcome of a tool result and closes the line.
    pub fn settle(mut self, result: &ToolResult, finished_at: impl Into<String>) -> Self {
        self.status = result.status;
        self.bytes_in = result.bytes_in;
        self.bytes_out = result.bytes_out;
        self.artifact_path = result.artifact_path.clone();
        self.artifact_hash = result.content_hash.clone();
        self.row_count = result.row_count;
        self.error_code = result.error_code;
        self.error_message = result.error_message.clone();
        self.duration_ms = result.duration_ms;
        self.run_id = result.run.as_ref().map(|run| run.run_id.clone());
        self.finished_at = finished_at.into();
        self
    }

    /// Closes a line that records an outcome without a tool result.
    pub fn closed(
        mut self,
        status: ToolStatus,
        bytes_out: u64,
        duration_ms: u64,
        finished_at: impl Into<String>,
    ) -> Self {
        self.status = status;
        self.bytes_out = bytes_out;
        self.duration_ms = duration_ms;
        self.finished_at = finished_at.into();
        self
    }
}
