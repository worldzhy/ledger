use std::path::Path;

use ledger_core::ToolCallRecord;
use serde::Serialize;

use crate::error::ToolError;
use crate::store;

pub const TOOL_CALLS_FILE: &str = "tool-calls.jsonl";
pub const CONTEXT_FILE: &str = "context.jsonl";

/// One line of `context.jsonl`: what was actually sent to a model, without
/// copying the data itself (ADR-008 decision four).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextManifest {
    pub endpoint: String,
    pub model: String,
    pub layers: String,
    pub files: usize,
    pub bytes: u64,
    pub hash: String,
    pub rules_version: String,
    pub recorded_at: String,
    pub session_id: String,
    pub run_id: Option<String>,
}

pub fn append_tool_call(session_dir: &Path, record: &ToolCallRecord) -> Result<(), ToolError> {
    store::append_jsonl(&session_dir.join(TOOL_CALLS_FILE), record)
}

pub fn append_context(session_dir: &Path, manifest: &ContextManifest) -> Result<(), ToolError> {
    store::append_jsonl(&session_dir.join(CONTEXT_FILE), manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::{
        ApprovalAction, ApprovalDecision, AuthorizationSource, ToolCallRecord, ToolCategory,
        ToolStatus,
    };

    #[test]
    fn audit_lines_are_appended_as_json() {
        let directory = tempfile::tempdir().expect("temp dir");
        let record = ToolCallRecord {
            id: String::from("call-1"),
            tool: String::from("db.query"),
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
            started_at: String::from("a"),
            finished_at: String::from("b"),
            duration_ms: 1,
            session_id: String::from("s"),
            run_id: None,
        };
        append_tool_call(directory.path(), &record).expect("append");
        append_tool_call(directory.path(), &record).expect("append");
        let text = std::fs::read_to_string(directory.path().join(TOOL_CALLS_FILE)).expect("read");
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"tool\":\"db.query\""));
    }
}
