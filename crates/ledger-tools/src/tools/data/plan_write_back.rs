use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use ledger_core::{
    ColumnSchema, TableRef, ToolCategory, ToolResult, ToolStatus, WriteBackColumnMap,
    WriteBackOperation, WriteBackPlan,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::dataset;
use crate::error::ToolError;

use super::*;

/// Input of `data.plan_write_back` (ADR-019 decision one).
///
/// The tool builds a **draft** logical plan: which already-processed batch
/// writes back to which target table, with which match keys and column map.
/// The draft is not frozen and not executed — it is the input the approval
/// card edits (under constrained dropdowns) before the two-gate chain runs.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanWriteBackInput {
    /// The processed batch whose rows get written back.
    pub source: TableRef,
    /// Target connection the plan writes to.
    pub connection_id: String,
    /// Target table name on the target connection (must exist in the
    /// connection's catalog so the constrained dropdown has real columns).
    pub target_table: String,
}

impl PlanWriteBackInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        Ok(PreparedCall {
            tool: String::from("data.plan_write_back"),
            target: destination(connection, &resolved.auth),
            category: ToolCategory::OutboundWrite,
            summary: format!(
                "起草回写计划：批次 {:?} → {}（{}）.{}",
                self.source,
                connection.label,
                access::kind_label(connection.kind),
                self.target_table
            ),
            impact: String::from(
                "仅生成回写计划草稿，不执行写入；计划经审批卡确认后才进入 dry-run 预检",
            ),
            reversible: true,
            fields: vec![
                format!(
                    "目标连接：{}（{}）",
                    connection.label,
                    access::kind_label(connection.kind)
                ),
                format!("目标表：{}", self.target_table),
                String::from("操作类型：update（修复回写）"),
            ],
            // A plan draft is a proposal, not an effect; the approval gate that
            // actually writes is the dry-run + execute chain downstream.
            permanent_allowed: false,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: self.target_table.clone(),
                action: ledger_core::PolicyAction::Write,
                fingerprint: destination(connection, &resolved.auth),
            }),
        })
    }
}

/// Reads the declared schema of the processed batch that becomes the write
/// source. Only extraction batches carry a known row schema today.
fn source_schema(workspace: &Path, source: &TableRef) -> Result<Vec<ColumnSchema>, ToolError> {
    match source {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory =
                dataset::extraction_dir(workspace, connection_id, resource, extraction_id)?;
            if !directory.join(dataset::MANIFEST_FILE).is_file() {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    format!("source batch `{extraction_id}` has no manifest; extract it first"),
                ));
            }
            let record = dataset::read_extraction_manifest(&directory)?;
            Ok(record.schema)
        }
        TableRef::WorkspaceFile { .. } | TableRef::QueryResult { .. } => Err(data_error(
            ErrorCode::InvalidRequest,
            "only an extraction batch can be the write-back source today",
        )),
    }
}

/// Resolves the target table's declared columns from the connection's
/// catalog. The constrained edit dropdown is fed by exactly this list.
fn target_schema(
    workspace: &Path,
    connection_id: &str,
    target_table: &str,
) -> Result<Vec<ColumnSchema>, ToolError> {
    let resource = access::catalog_resource(workspace, connection_id, target_table)?;
    resource.schema.ok_or_else(|| {
        data_error(
            ErrorCode::InvalidRequest,
            format!("target table `{target_table}` declares no schema; discover it with its columns first"),
        )
    })
}

/// Builds the draft column map. Same-named columns on both sides are the
/// natural correspondence; everything else is left for the user to correct
/// in the approval card (ADR-019: the plan is a draft, not an auto-executed
/// truth).
fn draft_column_map(source: &[ColumnSchema], target: &[ColumnSchema]) -> Vec<WriteBackColumnMap> {
    target
        .iter()
        .filter_map(|target_column| {
            source
                .iter()
                .find(|source_column| source_column.name == target_column.name)
                .map(|source_column| WriteBackColumnMap {
                    source: source_column.name.clone(),
                    target: target_column.name.clone(),
                })
        })
        .collect()
}

/// Chooses the draft match keys. The target table's primary key is the
/// natural join; without one the draft cannot know which row matches which,
/// so it stays empty for the user to fill in the approval card.
fn draft_match_keys(target: &ledger_core::Resource) -> Vec<String> {
    target.primary_key.clone()
}

pub struct DataPlanWriteBackTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataPlanWriteBackTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataPlanWriteBackTool {
    fn name(&self) -> &'static str {
        "data.plan_write_back"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.plan_write_back",
                "description": "Draft a write-back plan: which already-processed batch updates which target table. Returns the logical plan (match keys, column map) for the approval card to review and correct. Nothing is written; the plan only becomes executable after the two-gate dry-run + approval chain.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "source": {
                            "type": "object",
                            "description": "The processed extraction batch whose rows get written back.",
                            "required": ["kind", "connectionId", "resource", "extractionId"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["extractionBatch"] },
                                "connectionId": { "type": "string" },
                                "resource": { "type": "string" },
                                "extractionId": { "type": "string" }
                            }
                        },
                        "connectionId": {
                            "type": "string",
                            "description": "Target connection the plan writes to."
                        },
                        "targetTable": {
                            "type": "string",
                            "description": "Target table name; must already exist in the connection's catalog."
                        }
                    },
                    "required": ["source", "connectionId", "targetTable"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: PlanWriteBackInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: PlanWriteBackInput = parse_args(args)?;
        let source = source_schema(&ctx.workspace, &input.source)?;
        let target_resource = access::catalog_resource(
            &ctx.workspace,
            &input.connection_id,
            &input.target_table,
        )?;
        let target = target_schema(&ctx.workspace, &input.connection_id, &input.target_table)?;

        // Insert is out of scope this milestone (ADR-019 decision two:
        // repair write-back first). Fail closed rather than emit a plan the
        // host cannot honour.
        let operation = WriteBackOperation::Update;
        let column_map = draft_column_map(&source, &target);
        let match_keys = draft_match_keys(&target_resource);

        let plan = WriteBackPlan {
            connection_id: input.connection_id.clone(),
            target_table: input.target_table.clone(),
            operation,
            match_keys,
            column_map,
        };

        let (text, truncated) = bounded_text(&json!({
            "plan": plan,
            "note": "draft only — review and correct match keys / column map in the approval card; nothing is written yet"
        }));

        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tool_is_registered() {
        let builtin = crate::tools::Registry::builtin();
        assert!(builtin.get("data.plan_write_back").is_some());
    }

    #[test]
    fn draft_column_map_matches_same_named_columns_only() {
        let source = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_core::LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("corrected_value"),
                logical_type: ledger_core::LogicalType::String,
                nullable: true,
            },
        ];
        let target = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_core::LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("value"),
                logical_type: ledger_core::LogicalType::String,
                nullable: true,
            },
        ];
        let map = draft_column_map(&source, &target);
        // Only `id` shares a name; `corrected_value` → `value` is left for the
        // user to correct in the approval card (draft, not auto-truth).
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].source, "id");
        assert_eq!(map[0].target, "id");
    }

    #[test]
    fn match_keys_come_from_target_primary_key() {
        let resource = ledger_core::Resource {
            resource: String::from("customers"),
            kind: ledger_core::ResourceKind::Table,
            write_mode: ledger_core::WriteMode::Replace,
            schema: None,
            primary_key: vec![String::from("customer_id")],
        };
        assert_eq!(draft_match_keys(&resource), vec!["customer_id"]);
    }
}
