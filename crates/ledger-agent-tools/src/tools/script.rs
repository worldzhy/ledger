use async_trait::async_trait;
use ledger_types::{ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

const MAX_SOURCE_BYTES: usize = 1024 * 1024;

pub struct ScriptWriteTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScriptWriteInput {
    source: String,
}

#[async_trait]
impl Tool for ScriptWriteTool {
    fn name(&self) -> &'static str {
        "script.write"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "script.write",
                "description": "Register complete Python source as an immutable content-addressed script (maximum 1 MiB) and return its scriptHash. Before finalizing a Python DAG, call this tool and set task.finalize TransformSpec PythonScript.scriptHash to the returned value; identical source reuses the same immutable script.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "source": {
                            "type": "string",
                            "description": "Complete Python source code, at most 1 MiB."
                        }
                    },
                    "required": ["source"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ScriptWriteInput = parse_args(args)?;
        validate_source(&input.source)?;
        let script_hash = ledger_types::sha256_hex(input.source.as_bytes());
        Ok(PreparedCall {
            tool: String::from("script.write"),
            target: script_hash.clone(),
            category: ToolCategory::LocalWrite,
            summary: format!("登记不可变 Python 脚本 {}", &script_hash[..12]),
            impact: format!(
                "将 {} 字节 Python 源代码写入项目 Script 内容存储；相同源码复用既有版本",
                input.source.len()
            ),
            reversible: true,
            fields: vec![
                String::from("语言：Python"),
                format!("Script Hash：{script_hash}"),
                format!("源代码大小：{} 字节", input.source.len()),
            ],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ScriptWriteInput = parse_args(args)?;
        validate_source(&input.source)?;
        let pool = ledger_db::open(&ctx.project_dir).await.map_err(db_error)?;
        let content = ledger_db::ContentStore::new(&ctx.project_dir, pool)
            .await
            .map_err(db_error)?;
        let script_hash = content
            .put_script(&input.source, "agent")
            .await
            .map_err(db_error)?;

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            dataset: None,
            bytes_in: input.source.len() as u64,
            bytes_out: input.source.len() as u64,
            content_hash: Some(script_hash.clone()),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(json!({ "scriptHash": script_hash }).to_string()),
            run: None,
            duration_ms: 0,
        })
    }
}

fn validate_source(source: &str) -> Result<(), ToolError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(ToolError::TooLarge(format!(
            "Python 源代码 {} 字节，超过 {MAX_SOURCE_BYTES} 字节上限",
            source.len()
        )));
    }
    Ok(())
}

fn db_error(error: ledger_db::DbError) -> ToolError {
    ToolError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(project_dir: &std::path::Path) -> ToolContext {
        ToolContext::load(
            project_dir,
            &project_dir.join("global"),
            &project_dir.join("model.json"),
            "script-test",
            std::sync::Arc::new(ledger_settings::credentials::MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("tool context")
    }

    #[tokio::test]
    async fn writes_immutable_source_and_reuses_identical_content() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();
        let source = "print('immutable')\n";
        let arguments = json!({ "source": source }).to_string();
        let expected_hash = ledger_types::sha256_hex(source.as_bytes());

        let plan = registry
            .plan("script.write", &arguments, &ctx)
            .expect("script.write plan");
        assert!(plan.approval_required());
        assert_eq!(plan.prepared().target, expected_hash);
        let first = plan.execute(&ctx, "call-script-1").await;
        assert_eq!(first.status, ToolStatus::Succeeded);
        assert_eq!(first.content_hash.as_deref(), Some(expected_hash.as_str()));
        assert_eq!(
            serde_json::from_str::<Value>(first.text.as_deref().expect("script hash text"))
                .expect("script hash json")["scriptHash"],
            expected_hash
        );

        let second = registry
            .plan("script.write", &arguments, &ctx)
            .expect("duplicate plan")
            .execute(&ctx, "call-script-2")
            .await;
        assert_eq!(second.status, ToolStatus::Succeeded);
        assert_eq!(second.content_hash, first.content_hash);

        let pool = ledger_db::open(project_dir).await.expect("open database");
        let content = ledger_db::ContentStore::new(project_dir, pool.clone())
            .await
            .expect("content store");
        let path = content
            .script_path(&expected_hash)
            .await
            .expect("resolve script");
        assert_eq!(
            std::fs::read_to_string(path).expect("script source"),
            source
        );

        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM script WHERE script_hash = ?")
            .bind(&expected_hash)
            .fetch_one(&pool)
            .await
            .expect("script count");
        assert_eq!(count, 1);
        let origin: String = sqlx::query_scalar("SELECT source FROM script WHERE script_hash = ?")
            .bind(&expected_hash)
            .fetch_one(&pool)
            .await
            .expect("script origin");
        assert_eq!(origin, "agent");
    }

    #[test]
    fn rejects_source_over_one_mib_before_execution() {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctx = context(directory.path());
        let error = ScriptWriteTool
            .prepare(&json!({ "source": "x".repeat(MAX_SOURCE_BYTES + 1) }), &ctx)
            .expect_err("oversized source");
        assert!(matches!(error, ToolError::TooLarge(_)));
    }
}
