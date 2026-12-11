use async_trait::async_trait;
use ledger_types::{ScriptLanguage, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

const MAX_SOURCE_BYTES: usize = 1024 * 1024;

pub struct ScriptWriteTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScriptWriteInput {
    name: String,
    language: ScriptLanguage,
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
                "description": "Write a named immutable SQL or Python transform definition without executing it. Returns a TransformScript with scriptId and scriptHash. Bind the returned scriptId to a Transform node with TransformSpec.Script.scriptId, then save the complete candidate DAG with task.update_dag. Execution requires a task session, explicit user confirmation of the frozen DAG, and a TaskRun. Writing and previewing the script require no execution approval.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "description": "Meaningful lowercase kebab-case name, such as format-phone-us; never use adhoc."
                        },
                        "language": {
                            "type": "string",
                            "enum": ["sql", "python"]
                        },
                        "source": {
                            "type": "string",
                            "description": "Complete SQL or Python source code, at most 1 MiB. SQL is one read-only SELECT. Python reads LEDGER_INPUT_PATHS and writes LEDGER_OUTPUT_PATH."
                        }
                    },
                    "required": ["name", "language", "source"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn approval_required(&self) -> bool {
        false
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ScriptWriteInput = parse_args(args)?;
        validate_input(&input)?;
        let script_hash = ledger_types::sha256_hex(input.source.as_bytes());
        Ok(PreparedCall {
            tool: String::from("script.write"),
            target: input.name.clone(),
            category: ToolCategory::LocalWrite,
            summary: format!("写入不可变 {} 脚本 {}", input.language.as_str(), input.name),
            impact: String::from("只保存脚本定义，不执行转换；相同源码复用内容版本"),
            reversible: true,
            fields: vec![
                format!("语言：{}", input.language.as_str()),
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
        validate_input(&input)?;
        let pool = ledger_db::open(&ctx.project_dir).await.map_err(db_error)?;
        let content = ledger_db::ContentStore::new(&ctx.project_dir, pool)
            .await
            .map_err(db_error)?;
        let script = content
            .put_transform_script(
                &ledger_parquet_catalog::new_record_id(),
                &input.name,
                input.language,
                &input.source,
                "agent",
            )
            .await
            .map_err(db_error)?;
        let script_hash = script.script_hash.clone();

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            dataset: None,
            bytes_in: input.source.len() as u64,
            bytes_out: input.source.len() as u64,
            content_hash: Some(script_hash),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(serde_json::to_string(&script).map_err(|error| {
                ToolError::Protocol(format!("serialize transform script: {error}"))
            })?),
            run: None,
            duration_ms: 0,
        })
    }
}

fn validate_input(input: &ScriptWriteInput) -> Result<(), ToolError> {
    validate_name(&input.name)?;
    validate_source(&input.source)?;
    Ok(())
}

fn validate_name(name: &str) -> Result<(), ToolError> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name != "adhoc"
        && name.len() <= 64;
    if valid {
        Ok(())
    } else {
        Err(ToolError::InvalidRequest(String::from(
            "script name must be a meaningful lowercase kebab-case name of at most 64 characters, not adhoc",
        )))
    }
}

fn validate_source(source: &str) -> Result<(), ToolError> {
    if source.trim().is_empty() {
        return Err(ToolError::InvalidRequest(String::from(
            "script source must not be empty",
        )));
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(ToolError::TooLarge(format!(
            "script source is {} bytes, exceeding the {MAX_SOURCE_BYTES} byte limit",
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
    async fn writes_named_source_without_approval_and_reuses_content() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();
        let source = "print('immutable')\n";
        let arguments = json!({
            "name": "format-phone-us",
            "language": "python",
            "source": source,
        })
        .to_string();
        let expected_hash = ledger_types::sha256_hex(source.as_bytes());

        let plan = registry
            .plan("script.write", &arguments, &ctx)
            .expect("script.write plan");
        assert!(!plan.approval_required());
        assert_eq!(plan.prepared().target, "format-phone-us");
        let first = plan.execute(&ctx, "call-script-1").await;
        assert_eq!(first.status, ToolStatus::Succeeded);
        assert_eq!(first.content_hash.as_deref(), Some(expected_hash.as_str()));
        let first_script: ledger_types::TransformScript =
            serde_json::from_str(first.text.as_deref().expect("script json")).expect("script");
        assert_eq!(first_script.name, "format-phone-us");
        assert_eq!(first_script.language, ScriptLanguage::Python);
        assert_eq!(first_script.script_hash, expected_hash);

        let second = registry
            .plan("script.write", &arguments, &ctx)
            .expect("duplicate plan")
            .execute(&ctx, "call-script-2")
            .await;
        let second_script: ledger_types::TransformScript =
            serde_json::from_str(second.text.as_deref().expect("script json")).expect("script");
        assert_ne!(second_script.script_id, first_script.script_id);
        assert_eq!(second_script.script_hash, first_script.script_hash);

        let pool = ledger_db::open(project_dir).await.expect("open database");
        let content = ledger_db::ContentStore::new(project_dir, pool.clone())
            .await
            .expect("content store");
        assert_eq!(
            content
                .transform_script_source(&first_script.script_id)
                .await
                .expect("source"),
            source
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM script WHERE script_hash = ?")
            .bind(&expected_hash)
            .fetch_one(&pool)
            .await
            .expect("script count");
        assert_eq!(count, 1);
        let definitions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transform_script")
            .fetch_one(&pool)
            .await
            .expect("definition count");
        assert_eq!(definitions, 2);
    }

    #[test]
    fn rejects_invalid_names_and_oversized_source_before_execution() {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctx = context(directory.path());
        for name in ["adhoc", "Format Phone", "format--phone"] {
            let error = ScriptWriteTool
                .prepare(
                    &json!({ "name": name, "language": "sql", "source": "SELECT 1" }),
                    &ctx,
                )
                .expect_err("invalid name");
            assert!(matches!(error, ToolError::InvalidRequest(_)));
        }
        let error = ScriptWriteTool
            .prepare(
                &json!({
                    "name": "large-script",
                    "language": "python",
                    "source": "x".repeat(MAX_SOURCE_BYTES + 1),
                }),
                &ctx,
            )
            .expect_err("oversized source");
        assert!(matches!(error, ToolError::TooLarge(_)));
    }
}
