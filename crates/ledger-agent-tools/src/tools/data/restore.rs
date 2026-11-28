//! `data.restore`: replay a content-addressed snapshot parquet back into a
//! target table (ADR-028 decision one).
//!
//! Restore is an independent operation — it is not a reverse write-back pass.
//! It reads the snapshot the caller points at and writes its rows into the
//! target using the supplied plan. The plan's `strategy` is a runtime
//! parameter chosen by the caller to match the snapshot's semantics.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};

use ledger_connector_client::access;
use ledger_connector_client::ConnectorClient;
use ledger_connector_protocol::RestoreRequest;
use ledger_types::{ActivityKind, ToolCategory, ToolResult, ToolStatus, WriteBackPlan};

use super::{bounded_text, destination, parse_args, resolve, PreparedCall, Tool, ToolContext};
use crate::error::{data_error, ErrorCode, ToolError};

/// Inputs for `data.restore`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreInput {
    /// Connection id to write the snapshot into.
    pub connection_id: String,
    /// Target table (schema-qualified, e.g. `public.customers`).
    pub target_table: String,
    /// Absolute path of the snapshot parquet to replay.
    pub snapshot_path: String,
    /// Match keys for the write strategy.
    pub match_keys: Vec<String>,
    /// Write strategy — a runtime parameter the caller chooses.
    pub strategy: ledger_types::WriteStrategy,
}

/// `data.restore` tool.
pub struct DataRestoreTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataRestoreTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait::async_trait]
impl Tool for DataRestoreTool {
    fn name(&self) -> &'static str {
        "data.restore"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.restore",
                "description": "Replay a content-addressed snapshot parquet back into a target table. Restore is an independent operation — it reads the snapshot file and writes its rows into the target using the supplied plan. The strategy is a runtime parameter chosen by the caller.",
                "parameters": {
                    "type": "object",
                    "required": ["connectionId", "targetTable", "snapshotPath", "matchKeys", "strategy"],
                    "properties": {
                        "connectionId": {
                            "type": "string",
                            "description": "Connection id to replay the snapshot into."
                        },
                        "targetTable": {
                            "type": "string",
                            "description": "Schema-qualified target table, e.g. public.customers."
                        },
                        "snapshotPath": {
                            "type": "string",
                            "description": "Absolute path of the snapshot parquet to replay."
                        },
                        "matchKeys": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Match keys for the write strategy."
                        },
                        "strategy": {
                            "type": "string",
                            "enum": ["insertListed", "insertAndDeleteNotListed", "updateListed", "updateAndDeleteNotListed", "upsertListed", "upsertAndDeleteNotListed", "deleteListed", "deleteAll"],
                            "description": "Write strategy — a runtime parameter chosen by the caller."
                        }
                    }
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: RestoreInput = parse_args(args)?;
        let client = self.client.clone();
        let resolved = resolve(ctx, client.as_ref(), &input.connection_id)?;
        Ok(PreparedCall {
            tool: String::from("data.restore"),
            target: destination(&resolved.connection, &resolved.auth),
            category: ToolCategory::OutboundWrite,
            summary: format!(
                "回滚快照 {} → {}（{}）.{}",
                input.snapshot_path,
                resolved.connection.label,
                access::kind_label(resolved.connection.kind),
                input.target_table
            ),
            impact: String::from(
                "将把快照内容写回目标表；此操作不经过两道闸门，执行前请确认策略与快照语义匹配",
            ),
            reversible: false,
            fields: vec![],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
            write_back_plan: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: RestoreInput = parse_args(args)?;
        let client = self.client.clone();
        let resolved = resolve(ctx, client.as_ref(), &input.connection_id)?;

        let plan = WriteBackPlan {
            connection_id: input.connection_id.clone(),
            target_table: input.target_table.clone(),
            strategy: input.strategy,
            match_keys: input.match_keys.clone(),
            column_map: vec![],
        };

        let request = RestoreRequest {
            connection: resolved.connection.clone(),
            auth: if resolved.auth.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(resolved.auth.clone())
            },
            plan,
            activity_kind: ActivityKind::Apply,
            snapshot_path: input.snapshot_path.clone(),
        };

        let response = client.restore(&request).await.map_err(|error| {
            data_error(
                ErrorCode::Internal,
                format!("restore failed: {error}"),
            )
        })?;

        let (text, truncated) = bounded_text(&json!({
            "affectedRows": response.affected_rows,
            "writtenRows": response.written_rows,
            "insertedRows": response.inserted_rows,
            "updatedRows": response.updated_rows,
            "deletedRows": response.deleted_rows,
            "snapshotPath": input.snapshot_path,
            "targetTable": input.target_table,
            "strategy": format!("{:?}", input.strategy),
        }));

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: Some(response.written_rows),
            columns: Vec::new(),
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}
