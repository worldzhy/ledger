use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use ledger_core::{
    BatchStrategy, ColumnSchema, TableRef, ToolCategory, ToolResult, ToolStatus,
    WriteBackColumnMap, WriteBackPlan,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::dataset;
use crate::error::ToolError;

use super::*;

/// Which pass of a write-back run one `data.write_back` call initiates
/// (ADR-019 decision four).
///
/// `dryRun` is the first gate: the host reports how many rows the operation
/// would touch and captures the before-image snapshot, without mutating the
/// target. `execute` runs only after the user approves the dry-run preview
/// and the second gate (N == M) clears — this tool itself never executes; the
/// control plane re-runs dry-run and only then sends execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteBackModeInput {
    DryRun,
    Execute,
}

/// Input of `data.write_back` (ADR-019 decision one).
///
/// Symmetric with `data.extract`: extract pulls rows from an external
/// connection into the workspace; write-back pushes a processed batch from
/// the workspace back to an external target table. The tool builds the logical
/// plan (match keys, column map) and — on `dryRun` — returns it as the approval
/// basis; `execute` is gated downstream by the control plane.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackInput {
    /// The processed batch whose rows get written back.
    pub source: TableRef,
    /// Target connection the plan writes to.
    pub connection_id: String,
    /// Target table name on the target connection (must exist in the
    /// connection's catalog so the constrained dropdown has real columns).
    pub target_table: String,
    /// Which pass this call initiates.
    pub mode: WriteBackModeInput,
}

impl WriteBackInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        let mode_label = match self.mode {
            WriteBackModeInput::DryRun => String::from("预检（dry-run）"),
            WriteBackModeInput::Execute => String::from("执行（execute）"),
        };
        // The approval card edits the draft plan in place (match keys, column
        // map) before re-running dry-run. Build it at prepare time so the
        // structured plan rides on ApprovalRequest; execute passes stay
        // plan-less because the frozen task snapshot is the source of truth.
        let write_back_plan = match self.mode {
            WriteBackModeInput::DryRun => Some(build_plan(&ctx.workspace, self)?.0),
            WriteBackModeInput::Execute => None,
        };
        Ok(PreparedCall {
            tool: String::from("data.write_back"),
            target: destination(connection, &resolved.auth),
            category: ToolCategory::OutboundWrite,
            summary: format!(
                "回写{mode_label}：批次 {:?} → {}（{}）.{}",
                self.source,
                connection.label,
                access::kind_label(connection.kind),
                self.target_table
            ),
            impact: match self.mode {
                WriteBackModeInput::DryRun => String::from(
                    "仅预检影响行数并生成回写计划草稿，不写入目标表；经审批确认后才进入执行",
                ),
                WriteBackModeInput::Execute => {
                    String::from("将把处理批次写入目标表；执行前会自动重跑预检，行数漂移即阻断")
                }
            },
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
            // Every write-back pass is an outbound mutation; the approval gate
            // (dry-run preview → two-gate chain) decides whether it actually
            // runs. Never permanently allowed.
            permanent_allowed: false,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: self.target_table.clone(),
                action: ledger_core::PolicyAction::Write,
                fingerprint: destination(connection, &resolved.auth),
            }),
            write_back_plan,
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

/// Builds the logical plan shared by both passes.
fn build_plan(
    workspace: &Path,
    input: &WriteBackInput,
) -> Result<(WriteBackPlan, Vec<ColumnSchema>, Vec<ColumnSchema>), ToolError> {
    let source = source_schema(workspace, &input.source)?;
    let target_resource =
        access::catalog_resource(workspace, &input.connection_id, &input.target_table)?;
    let target = target_schema(workspace, &input.connection_id, &input.target_table)?;

    // Default to UpdateListed (repair write-back) until the approval card
    // lets the user pick from the full BatchStrategy enum.
    let strategy = BatchStrategy::UpdateListed;
    let column_map = draft_column_map(&source, &target);
    let match_keys = draft_match_keys(&target_resource);

    let plan = WriteBackPlan {
        connection_id: input.connection_id.clone(),
        target_table: input.target_table.clone(),
        strategy,
        match_keys,
        column_map,
    };
    Ok((plan, source, target))
}

pub struct DataWriteBackTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataWriteBackTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataWriteBackTool {
    fn name(&self) -> &'static str {
        "data.write_back"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.write_back",
                "description": "Push a processed extraction batch back to an external target table (the counterpart of data.extract). On dryRun, returns the logical plan (match keys, column map) and the row-count preview for the approval card; execute runs only after approval and the second-gate N/M check. Nothing is written until execute clears.",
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
                            "description": "Target connection the batch writes to."
                        },
                        "targetTable": {
                            "type": "string",
                            "description": "Target table name; must already exist in the connection's catalog."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["dryRun", "execute"],
                            "description": "dryRun previews affected rows and returns the plan; execute writes after approval."
                        }
                    },
                    "required": ["source", "connectionId", "targetTable", "mode"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: WriteBackInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: WriteBackInput = parse_args(args)?;
        let (plan, _source, _target) = build_plan(&ctx.workspace, &input)?;

        // Dry-run is the first gate: actually send the pass to the connector
        // host, capture the affected-rows preview, and persist it as the
        // approval snapshot (plan + preview + source batch). The approval
        // card then reads this N to render its resident preview block.
        if input.mode == WriteBackModeInput::DryRun {
            let TableRef::ExtractionBatch {
                connection_id: src_conn,
                resource: src_res,
                extraction_id,
            } = &input.source
            else {
                return Err(data_error(
                    ErrorCode::InvalidRequest,
                    "only an extraction batch can be the write-back source today",
                ));
            };
            let resolved = access::resolve(
                &ctx.workspace,
                &input.connection_id,
                &ctx.connections,
                self.client.as_ref(),
                ctx.credentials.as_ref(),
            )?;
            let batch_dir =
                dataset::extraction_dir(&ctx.workspace, src_conn, src_res, extraction_id)?;
            let snapshot_dir = format!(".ledger/write-back-snapshots/{extraction_id}");
            let preview = crate::write_back::dry_run(
                self.client.as_ref(),
                &crate::write_back::WriteBackParams {
                    connection: &resolved.connection,
                    auth: &resolved.auth,
                    plan: &plan,
                    batch_dir: &batch_dir,
                    snapshot_dir: Some(snapshot_dir),
                },
            )
            .await?;

            let pending = ledger_core::WriteBackPending {
                plan: plan.clone(),
                approved_preview: preview.clone(),
                source: input.source.clone(),
            };
            crate::write_back::save_pending(&ctx.workspace, extraction_id, &pending)?;

            let (text, truncated) = bounded_text(&json!({
                "plan": plan,
                "preview": preview,
                "mode": "dryRun",
                "note": "dry-run: review and correct match keys / column map in the approval card; nothing is written yet"
            }));
            return Ok(ToolResult {
                protocol: String::from(ledger_core::TOOL_PROTOCOL),
                status: ToolStatus::Succeeded,
                error_code: None,
                error_message: None,
                artifact_path: None,
                bytes_in: 0,
                bytes_out: 0,
                content_hash: None,
                row_count: Some(preview.affected_rows),
                columns: Vec::new(),
                truncated,
                status_code: None,
                text: Some(text),
                run: None,
                duration_ms: 0,
            });
        }

        // Execute mode: read the pending snapshot, run the second gate
        // (N == M), and — if it passes — execute and fold the result into
        // a RunRecord.write_back. This is the real execution path, not a
        // plan-less placeholder anymore.
        let TableRef::ExtractionBatch {
            connection_id: src_conn,
            resource: src_res,
            extraction_id,
        } = &input.source
        else {
            return Err(data_error(
                ErrorCode::InvalidRequest,
                "only an extraction batch can be the write-back source today",
            ));
        };

        // Read the approval snapshot (the frozen plan + approved N).
        let pending = crate::write_back::read_pending(&ctx.workspace, extraction_id)?
            .ok_or_else(|| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!("no pending approval snapshot for extraction `{extraction_id}`; run dryRun first"),
                )
            })?;

        // Resolve connection and credentials for the execute pass.
        let resolved = access::resolve(
            &ctx.workspace,
            &input.connection_id,
            &ctx.connections,
            self.client.as_ref(),
            ctx.credentials.as_ref(),
        )?;
        let batch_dir = dataset::extraction_dir(&ctx.workspace, src_conn, src_res, extraction_id)?;
        let snapshot_dir = format!(".ledger/write-back-snapshots/{extraction_id}");

        // Second gate: re-run dry-run, compare approved vs rerun breakdown.
        let outcome = crate::write_back::execute_with_second_gate(
            self.client.as_ref(),
            &crate::write_back::WriteBackParams {
                connection: &resolved.connection,
                auth: &resolved.auth,
                plan: &pending.plan,
                batch_dir: &batch_dir,
                snapshot_dir: Some(snapshot_dir),
            },
            &pending.approved_preview,
        )
        .await?;

        let written_rows = match outcome {
            crate::write_back::SecondGateOutcome::Blocked {
                approved,
                rerun,
                drifted_fields,
            } => {
                let (text, truncated) = bounded_text(&json!({
                    "mode": "execute",
                    "blocked": true,
                    "approved": approved,
                    "rerun": rerun,
                    "drifted_fields": drifted_fields,
                    "note": format!(
                        "second gate blocked: breakdown drifted on {:?}; re-approve the dry-run preview and try again",
                        drifted_fields
                    )
                }));
                return Ok(ToolResult {
                    protocol: String::from(ledger_core::TOOL_PROTOCOL),
                    status: ToolStatus::Failed,
                    error_code: Some(ErrorCode::InvalidRequest),
                    error_message: Some(format!("breakdown drift on {:?}", drifted_fields)),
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
                });
            }
            crate::write_back::SecondGateOutcome::Executed {
                written_rows,
                rerun_preview,
            } => (written_rows, Some(rerun_preview)),
        };

        // Fold the approved plan + preview + rerun + written rows into a
        // WriteBackRecord. write-back does not go through docker, so the
        // full RunRecord (engine/image/mounts/network/...) does not apply;
        // the WriteBackRecord is persisted as its own file under the
        // write-back runs directory.
        let write_back_record = ledger_core::WriteBackRecord {
            plan: pending.plan.clone(),
            approved_preview: pending.approved_preview.clone(),
            rerun_preview,
            second_gate_passed: Some(true),
            written_rows: Some(written_rows),
            reconciliation: None,
        };

        // Persist: .ledger/write-back-runs/<extraction_id>/run.json
        let run_dir = crate::store::ledger_dir(&ctx.workspace)
            .join("write-back-runs")
            .join(extraction_id);
        std::fs::create_dir_all(&run_dir)?;
        crate::store::write_json(&run_dir.join("run.json"), &write_back_record)?;

        // Remove the pending snapshot — it has been folded into the run record.
        crate::write_back::delete_pending(&ctx.workspace, extraction_id)?;

        let (text, truncated) = bounded_text(&json!({
            "mode": "execute",
            "written_rows": written_rows,
            "record_path": format!(".ledger/write-back-runs/{extraction_id}/run.json"),
            "note": "execute completed; the write-back record has been persisted"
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
            row_count: Some(written_rows),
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
    fn write_back_tool_is_registered() {
        let builtin = crate::tools::Registry::builtin();
        assert!(builtin.get("data.write_back").is_some());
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
