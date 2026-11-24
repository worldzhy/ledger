use async_trait::async_trait;
use ledger_core::{DiffRecord, DiffStatus, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::diff::{self, DiffParams};
use crate::error::{data_error, ErrorCode, ToolError};

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffInput {
    pub left: TableRef,
    pub right: TableRef,
    #[serde(default)]
    pub key_columns: Option<Vec<String>>,
    #[serde(default)]
    pub retry_of: Option<RecordRef>,
}

impl DiffInput {
    pub(super) fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let keys = match &self.key_columns {
            Some(columns) if columns.is_empty() => String::from("集合比较（不按键）"),
            Some(columns) => columns.join(", "),
            None => String::from("取自两侧批次的声明"),
        };
        validate_diff_retry(ctx, self.retry_of.as_ref())?;
        let mut fields = vec![
            format!("左输入：{}", explain(&self.left)),
            format!("右输入：{}", explain(&self.right)),
            format!("键列：{keys}"),
        ];
        if let Some(target) = &self.retry_of {
            fields.push(format!("重试来源：{}", target.id));
        }
        Ok(PreparedCall {
            tool: String::from("data.diff"),
            target: String::from("workspace"),
            category: ToolCategory::InboundRead,
            summary: format!("比较{}与{}", explain(&self.left), explain(&self.right)),
            impact: String::from(
                "只读两侧本地输入，结果写入 .ledger/diffs/<diffId>/result.parquet，不改动输入",
            ),
            reversible: true,
            fields,
            // Local read-only diff: audited, but never granted permanently.
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }
}

pub struct DataDiffTool;

#[async_trait]
impl Tool for DataDiffTool {
    fn name(&self) -> &'static str {
        "data.diff"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.diff",
                "description": "Compare two immutable inputs record by record and write result.parquet under .ledger/diffs. Workspace files may be CSV, TSV, XLSX/XLS (first worksheet) or Parquet; keyColumns is required for workspace files and query results, and an empty array means set comparison. Failures still leave a DiffRecord and return its diffId and errorCode.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "left": table_ref_schema(),
                        "right": table_ref_schema(),
                        "keyColumns": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Key columns in order; empty array means set comparison."
                        },
                        "retryOf": {
                            "type": "object",
                            "description": "Diff record this call retries; it must name an existing diff record.",
                            "required": ["kind", "id"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["diff"] },
                                "id": { "type": "string" }
                            }
                        }
                    },
                    "required": ["left", "right"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DiffInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DiffInput = parse_args(args)?;
        validate_diff_retry(ctx, input.retry_of.as_ref())?;
        let params = DiffParams {
            left: input.left,
            right: input.right,
            key_columns: input.key_columns,
            initiator: agent(ctx, call_id),
            retry_of: input.retry_of,
        };
        let workspace = ctx.workspace.clone();
        let outcome = tokio::task::spawn_blocking(move || diff::diff(&workspace, params))
            .await
            .map_err(|error| {
                data_error(ErrorCode::Internal, format!("diff task failed: {error}"))
            })??;
        Ok(result_of(ctx, outcome.record, outcome.message))
    }
}

fn result_of(ctx: &ToolContext, record: DiffRecord, message: Option<String>) -> ToolResult {
    match record.status {
        DiffStatus::Succeeded => {
            let counts = record.counts.unwrap_or_default();
            let path = record
                .result_ref
                .clone()
                .map(|name| {
                    dataset::diff_dir(&ctx.workspace, &record.diff_id)
                        .map(|directory| ctx.relative(&directory.join(name)))
                })
                .transpose()
                .ok()
                .flatten();
            let rows = counts
                .added
                .saturating_add(counts.removed)
                .saturating_add(counts.changed.saturating_mul(2));
            let bytes_out = path
                .as_ref()
                .and_then(|relative| std::fs::metadata(ctx.workspace.join(relative)).ok())
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            let (text, truncated) = bounded_text(&json!({
                "diffId": record.diff_id,
                "keyColumns": record.key_columns,
                "counts": counts,
                "resultRef": &path,
                "logicalHash": record.logical_hash,
                "schemaDelta": record.schema_delta,
            }));
            ToolResult {
                protocol: String::from(ledger_core::TOOL_PROTOCOL),
                status: ToolStatus::Succeeded,
                error_code: None,
                error_message: None,
                artifact_path: path,
                bytes_in: 0,
                bytes_out,
                content_hash: record.result_hash,
                row_count: Some(rows),
                columns: Vec::new(),
                truncated,
                status_code: None,
                text: Some(text),
                run: None,
                duration_ms: 0,
            }
        }
        DiffStatus::Failed => {
            let code = record
                .error_code
                .unwrap_or_else(|| ErrorCode::Internal.to_string());
            let (text, truncated) = bounded_text(&json!({
                "diffId": record.diff_id,
                "status": "failed",
                "errorCode": &code,
                "keyColumns": record.key_columns,
            }));
            let mut result = ToolResult::failed(
                &code,
                message.unwrap_or_else(|| String::from("diff failed")),
                0,
            );
            result.text = Some(text);
            result.truncated = truncated;
            result
        }
    }
}
