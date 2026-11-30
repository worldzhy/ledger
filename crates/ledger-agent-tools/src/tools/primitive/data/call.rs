use std::sync::Arc;

use async_trait::async_trait;
use ledger_connector_protocol::CallToolRequest;
use ledger_types::{ActivityKind, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use ledger_connector_client::ConnectorClient;

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallInput {
    pub connection_id: String,
    /// Tool name as exposed by the connection's catalog.
    pub name: String,
    /// Tool arguments; an empty object means the tool takes none.
    #[serde(default)]
    pub arguments: Value,
}

impl CallInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        let arguments_text =
            if self.arguments.is_null() || self.arguments == Value::Object(Default::default()) {
                String::from("无参数")
            } else {
                self.arguments.to_string()
            };
        Ok(PreparedCall {
            tool: String::from("data.call"),
            target: destination(connection, &resolved.auth),
            category: ToolCategory::OutboundWrite,
            summary: format!(
                "在 {}（{}）上调用动作型工具 {}",
                connection.label,
                access::kind_label(connection.kind),
                self.name
            ),
            impact: format!(
                "对 {} 执行一次性动作，不写入数据集批次；响应落入会话产物目录 .ledger/sessions/{}/artifacts/{}",
                connection.label, ctx.session_id, self.name
            ),
            reversible: false,
            fields: vec![
                format!("连接：{}（{}）", connection.label, access::kind_label(connection.kind)),
                format!("工具：{}", self.name),
                format!("参数：{arguments_text}"),
            ],
            // Action tools are one-shot, irreversible external effects; a
            // permanent grant would let every future call on this connection
            // skip approval, so the default is per-call (ADR-020 decision
            // four: approval is on by default).
            permanent_allowed: false,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: self.name.clone(),
                action: ledger_types::PolicyAction::Write,
                fingerprint: destination(connection, &resolved.auth),
            }),
            deliver_plan: None,
            deliver_source: None,
            deliver_task_run_id: None,
        })
    }
}

pub struct DataCallTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataCallTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataCallTool {
    fn name(&self) -> &'static str {
        "data.call"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.call",
                "description": "Invoke one action-style tool exposed by an MCP connection (e.g. post a message, create an issue). The result returns inline and is archived as a session artifact; it never lands in a dataset batch.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": { "type": "string" },
                        "name": {
                            "type": "string",
                            "description": "Tool name from the connection's catalog."
                        },
                        "arguments": {
                            "type": "object",
                            "description": "Tool arguments; omit when the tool takes none."
                        }
                    },
                    "required": ["connectionId", "name"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: CallInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: CallInput = parse_args(args)?;
        let resolved = resolve(ctx, self.client.as_ref(), &input.connection_id)?;
        let connection = &resolved.connection;
        let arguments = if input.arguments.is_null() {
            Value::Object(Default::default())
        } else {
            input.arguments.clone()
        };
        let response = self
            .client
            .call_tool(&CallToolRequest {
                connection: connection.clone(),
                auth: serde_json::Value::String(resolved.auth.clone()),
                name: input.name.clone(),
                arguments,
                // A data.call is an outward action; the host opens a writable
                // MCP connection for it only when stamped Deliver (ADR-028).
                activity_kind: ActivityKind::Deliver,
            })
            .await?;

        // Archive the one-shot response as a session artifact (ADR-020
        // decision three) so the conversation can refer back to it.
        let artifact = ctx.artifact_file(call_id, &format!("{}.json", input.name))?;
        let body = serde_json::to_string_pretty(&json!({
            "tool": input.name,
            "isError": response.is_error,
            "content": response.content,
        }))
        .map_err(|error| {
            crate::error::data_error(
                crate::error::ErrorCode::Internal,
                format!("tool result could not be archived: {error}"),
            )
        })?;
        std::fs::write(&artifact, body).map_err(|error| {
            crate::error::data_error(
                crate::error::ErrorCode::Internal,
                format!("tool result could not be archived: {error}"),
            )
        })?;
        let artifact_relative = ctx.relative(&artifact);

        let (text, truncated) = bounded_text(&json!({
            "tool": input.name,
            "isError": response.is_error,
            "content": response.content,
            "artifact": artifact_relative,
        }));

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: if response.is_error {
                ToolStatus::Failed
            } else {
                ToolStatus::Succeeded
            },
            error_code: None,
            error_message: None,
            artifact_path: Some(artifact_relative),
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: None,
            columns: Vec::new(),
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}
