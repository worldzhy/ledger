use std::sync::Arc;

use async_trait::async_trait;
use ledger_core::{ColumnInfo, TableRef, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connector_client::ConnectorClient;
use crate::dataset;
use crate::error::ToolError;
use crate::extraction::{self, ExtractParams};

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractInput {
    pub connection_id: String,
    pub resource: String,
    #[serde(default)]
    pub cursor: Option<Value>,
    #[serde(default)]
    pub retry_of: Option<RecordRef>,
}

impl ExtractInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        let resource =
            access::catalog_resource(&ctx.workspace, &self.connection_id, &self.resource)?;
        validate_extraction_retry(
            ctx,
            &self.connection_id,
            &self.resource,
            self.retry_of.as_ref(),
        )?;
        let cursor = match &self.cursor {
            Some(cursor) => serde_json::to_string(cursor).unwrap_or_default(),
            None => access::stored_cursor(&ctx.workspace, &self.connection_id, &self.resource)?
                .map(|cursor| serde_json::to_string(&cursor).unwrap_or_default())
                .unwrap_or_else(|| String::from("无（从头读取）")),
        };
        let columns = resource
            .schema
            .as_ref()
            .map(|schema| schema.len())
            .unwrap_or(0);
        Ok(PreparedCall {
            tool: String::from("data.extract"),
            target: destination(connection, &resolved.auth),
            category: ToolCategory::InboundRead,
            summary: format!("从 {} 抽取资源 {}", connection.label, resource.resource),
            impact: format!(
                "写入 .ledger/extractions/{}/{}/{}/，行数未知（完成后回填），不改动源端",
                connection.connection_id,
                dataset::encode_resource(&resource.resource).unwrap_or_default(),
                "<extractionId>"
            ),
            reversible: true,
            fields: vec![
                format!(
                    "连接：{}（{}）",
                    connection.label,
                    access::kind_label(connection.kind)
                ),
                format!("资源：{}（{} 列）", resource.resource, columns),
                format!("写入模式：{:?}", resource.write_mode),
                format!(
                    "主键：{}",
                    if resource.primary_key.is_empty() {
                        String::from("无（仅支持集合比较）")
                    } else {
                        resource.primary_key.join(", ")
                    }
                ),
                format!("起始水位：{cursor}"),
            ]
            .into_iter()
            .chain(
                // When the connection is not read-only, extract may carry a
                // write-back plan back to the source; the approval card must
                // surface this so the user decides with full context (ADR-020
                // decision four).
                (!connection.read_only)
                    .then(|| String::from("写权限已放开：本次抽取可能附带源端回写"))
                    .into_iter(),
            )
            .chain(
                self.retry_of
                    .iter()
                    .map(|target| format!("重试来源：{}", target.id)),
            )
            .collect(),
            permanent_allowed: true,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: resource.resource.clone(),
                action: ledger_core::PolicyAction::Read,
                fingerprint: destination(connection, &resolved.auth),
            }),
        })
    }
}

pub struct DataExtractTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataExtractTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataExtractTool {
    fn name(&self) -> &'static str {
        "data.extract"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.extract",
                "description": "Extract one catalogued resource into an immutable Parquet batch under .ledger/extractions and advance its cursor. Returns the extraction id, row count, byte count, content hash and the TableRef of the new batch.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": { "type": "string" },
                        "resource": {
                            "type": "string",
                            "description": "Resource name from the catalog."
                        },
                        "cursor": {
                            "type": "object",
                            "description": "Opaque connector cursor; omit to continue from the stored cursor."
                        },
                        "retryOf": {
                            "type": "object",
                            "description": "Extraction record this call retries; it must belong to the same resource.",
                            "required": ["kind", "id"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["extraction"] },
                                "id": { "type": "string" }
                            }
                        }
                    },
                    "required": ["connectionId", "resource"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ExtractInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ExtractInput = parse_args(args)?;
        let resolved = resolve(ctx, self.client.as_ref(), &input.connection_id)?;
        let resource =
            access::catalog_resource(&ctx.workspace, &input.connection_id, &input.resource)?;
        validate_extraction_retry(
            ctx,
            &input.connection_id,
            &input.resource,
            input.retry_of.as_ref(),
        )?;
        let cursor = match &input.cursor {
            Some(cursor) => Some(cursor.clone()),
            None => access::stored_cursor(&ctx.workspace, &input.connection_id, &input.resource)?,
        };
        let params = ExtractParams {
            connection: &resolved.connection,
            resource: &resource,
            cursor,
            initiator: agent(ctx, call_id),
            retry_of: input.retry_of.clone(),
            run_id: None,
        };
        let record = extraction::extract(
            &ctx.workspace,
            self.client.as_ref(),
            &resolved.auth,
            &params,
        )
        .await?;

        let directory = dataset::extraction_dir(
            &ctx.workspace,
            &record.connection_id,
            &record.resource,
            &record.extraction_id,
        )?;
        let artifact = record
            .files
            .first()
            .map(|file| ctx.relative(&directory.join(&file.path)));
        let sha256 = record.files.first().map(|file| file.sha256.clone());
        let dataset_ref = TableRef::ExtractionBatch {
            connection_id: record.connection_id.clone(),
            resource: record.resource.clone(),
            extraction_id: record.extraction_id.clone(),
        };
        let columns = record
            .schema
            .iter()
            .map(|column| ColumnInfo {
                name: column.name.clone(),
                kind: column.logical_type.label(),
            })
            .collect();
        let (text, truncated) = bounded_text(&json!({
            "extractionId": record.extraction_id,
            "rowCount": record.row_count,
            "bytes": record.bytes,
            "sha256": sha256,
            "contentHash": record.content_hash,
            "dataset": dataset_ref,
        }));

        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: artifact,
            bytes_in: 0,
            bytes_out: record.bytes,
            content_hash: sha256,
            row_count: Some(record.row_count),
            columns,
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}

// -------------------------------------------------------------------- diff
