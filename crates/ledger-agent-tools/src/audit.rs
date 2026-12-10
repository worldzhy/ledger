use std::path::Path;

use ledger_types::ToolCallRecord;

use crate::error::ToolError;

pub use ledger_types::ContextRecord as ContextManifest;

pub async fn append_tool_call(
    project_dir: &Path,
    record: &ToolCallRecord,
) -> Result<(), ToolError> {
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::insert_tool_call_record(&pool, record)
        .await
        .map_err(db_error)
}

/// Loads every recorded tool call of the project, oldest first.
pub async fn load_tool_calls(project_dir: &Path) -> Result<Vec<ToolCallRecord>, ToolError> {
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::load_tool_calls(&pool).await.map_err(db_error)
}

pub async fn append_context(
    project_dir: &Path,
    manifest: &ContextManifest,
) -> Result<(), ToolError> {
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::insert_context_record(&pool, manifest)
        .await
        .map_err(db_error)
}

pub async fn load_context_records(
    project_dir: &Path,
    session_id: &str,
) -> Result<Vec<ContextManifest>, ToolError> {
    let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
    ledger_db::list_context_records(&pool, session_id)
        .await
        .map_err(db_error)
}

fn db_error(error: ledger_db::DbError) -> ToolError {
    ToolError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        ApprovalAction, ApprovalDecision, AuthorizationSource, ToolCallRecord, ToolCategory,
        ToolStatus,
    };

    #[tokio::test]
    async fn load_tool_calls_reads_every_session_in_time_order() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let first = crate::session::create(project_dir)
            .await
            .expect("session a");
        let second = crate::session::create(project_dir)
            .await
            .expect("session b");
        append_tool_call(
            project_dir,
            &sample("call-a", &first.id, "2026-11-23T00:00:02Z"),
        )
        .await
        .expect("append a");
        append_tool_call(
            project_dir,
            &sample("call-b", &second.id, "2026-11-23T00:00:01Z"),
        )
        .await
        .expect("append b");

        let calls = load_tool_calls(project_dir).await.expect("load");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call-b");
        assert_eq!(calls[1].session_id, first.id);
        assert!(!crate::session::dir(project_dir, &first.id)
            .expect("dir")
            .join("tool-calls.jsonl")
            .exists());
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
            finished_at: String::from("2026-12-09T00:00:01Z"),
            duration_ms: 1,
            session_id: session_id.to_string(),
            run_id: None,
            task_run_id: None,
        }
    }
}
