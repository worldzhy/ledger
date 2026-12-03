use std::fs;
use std::path::Path;

use ledger_types::ToolCallRecord;

use crate::error::ToolError;
use ledger_workspace::store;

pub const TOOL_CALLS_FILE: &str = "tool-calls.jsonl";
pub const CONTEXT_FILE: &str = "context.jsonl";

pub use ledger_types::ContextRecord as ContextManifest;

pub fn append_tool_call(session_dir: &Path, record: &ToolCallRecord) -> Result<(), ToolError> {
    Ok(store::append_jsonl(
        &session_dir.join(TOOL_CALLS_FILE),
        record,
    )?)
}

/// Loads every recorded tool call of the project_dir, oldest first. Used by the
/// read-only trace graph (ADR-005).
pub fn load_tool_calls(project_dir: &Path) -> Result<Vec<ToolCallRecord>, ToolError> {
    let directory = store::sessions_dir(project_dir);
    if !directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut calls = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        calls.extend(store::read_jsonl::<ToolCallRecord>(
            &entry.path().join(TOOL_CALLS_FILE),
        )?);
    }
    calls.sort_by(|left, right| left.started_at.cmp(&right.started_at));
    Ok(calls)
}

pub fn append_context(session_dir: &Path, manifest: &ContextManifest) -> Result<(), ToolError> {
    Ok(store::append_jsonl(
        &session_dir.join(CONTEXT_FILE),
        manifest,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        ApprovalAction, ApprovalDecision, AuthorizationSource, ToolCallRecord, ToolCategory,
        ToolStatus,
    };

    #[test]
    fn audit_lines_are_appended_as_json() {
        let directory = tempfile::tempdir().expect("temp dir");
        let record = sample("call-1", "s", "a");
        append_tool_call(directory.path(), &record).expect("append");
        append_tool_call(directory.path(), &record).expect("append");
        let text = std::fs::read_to_string(directory.path().join(TOOL_CALLS_FILE)).expect("read");
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"tool\":\"connection.preview\""));
    }

    #[test]
    fn load_tool_calls_reads_every_session_in_time_order() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        for (session, id, started_at) in [
            ("a", "call-a", "2026-11-23T00:00:02Z"),
            ("b", "call-b", "2026-11-23T00:00:01Z"),
        ] {
            let session_dir = crate::session::dir(project_dir, session).expect("session dir");
            append_tool_call(&session_dir, &sample(id, session, started_at)).expect("append");
        }

        let calls = load_tool_calls(project_dir).expect("load");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call-b");
        assert_eq!(calls[1].session_id, "a");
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
            finished_at: String::from("b"),
            duration_ms: 1,
            session_id: session_id.to_string(),
            run_id: None,
        }
    }
}
