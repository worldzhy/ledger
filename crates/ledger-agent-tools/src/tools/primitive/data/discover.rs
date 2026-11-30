use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use ledger_connector_client::ConnectorClient;

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverInput {
    pub connection_id: String,
}

impl DiscoverInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        Ok(PreparedCall {
            tool: String::from("data.discover"),
            target: destination(connection, &resolved.auth),
            category: ToolCategory::InboundRead,
            summary: format!(
                "发现 {}（{}）的资源目录",
                connection.label,
                access::kind_label(connection.kind)
            ),
            impact: format!(
                "只读取源端元数据，写入 .ledger/connections/{}/catalog.json，不抽取数据",
                connection.connection_id
            ),
            reversible: true,
            fields: vec![
                format!("连接：{}", connection.label),
                format!("类型：{}", access::kind_label(connection.kind)),
                format!(
                    "端点：{}",
                    if connection.endpoint.is_empty() {
                        "未记录"
                    } else {
                        &connection.endpoint
                    }
                ),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: String::from(ledger_types::ANY_RESOURCE),
                action: ledger_types::PolicyAction::Read,
                fingerprint: destination(connection, &resolved.auth),
            }),
            deliver_plan: None,
            deliver_source: None,
            deliver_task_run_id: None,
        })
    }
}

pub struct DataDiscoverTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataDiscoverTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataDiscoverTool {
    fn name(&self) -> &'static str {
        "data.discover"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.discover",
                "description": "List the resources of a configured connection and record their schema, primary key and write mode in .ledger/connections/<id>/catalog.json. Returns the catalog fingerprint and a per-resource schema summary.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": { "type": "string" }
                    },
                    "required": ["connectionId"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DiscoverInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DiscoverInput = parse_args(args)?;
        let resolved = resolve(ctx, self.client.as_ref(), &input.connection_id)?;
        let catalog = extraction::discover(
            &ctx.project_dir,
            &resolved.connection,
            self.client.as_ref(),
            &resolved.auth,
        )
        .await?;

        let resources: Vec<Value> = catalog
            .resources
            .iter()
            .map(|resource| {
                json!({
                    "resource": resource.resource,
                    "kind": resource.kind,
                    "writeMode": resource.write_mode,
                    "primaryKey": resource.primary_key,
                    "columns": resource.schema.as_ref().map(|schema| {
                        schema
                            .iter()
                            .map(|column| {
                                json!({
                                    "name": column.name,
                                    "type": column.logical_type.label(),
                                    "nullable": column.nullable,
                                })
                            })
                            .collect::<Vec<_>>()
                    }),
                })
            })
            .collect();
        let (text, truncated) = bounded_text(&json!({
            "catalogFingerprint": catalog.fingerprint,
            "resourceCount": catalog.resources.len(),
            "resources": resources,
        }));

        let _ = call_id;
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: Some(catalog.resources.len() as u64),
            columns: Vec::new(),
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}

// ----------------------------------------------------------------- extract
