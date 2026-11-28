use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{ColumnSchema, TableRef, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use ledger_workspace::dataset;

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
    Rollback,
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
            WriteBackModeInput::Rollback => String::from("回滚（rollback）"),
        };
        // The approval card edits the draft plan in place (match keys, column
        // map) before re-running dry-run. Build it at prepare time so the
        // structured plan rides on ApprovalRequest; execute passes stay
        // plan-less because the frozen task snapshot is the source of truth.
        let write_back_plan = match self.mode {
            WriteBackModeInput::DryRun => Some(
                ledger_workspace::write_back::build_plan(
                    &ctx.project_dir,
                    &self.source,
                    &self.connection_id,
                    &self.target_table,
                )?
                .0,
            ),
            WriteBackModeInput::Execute | WriteBackModeInput::Rollback => None,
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
                WriteBackModeInput::Rollback => String::from(
                    "将用预检时的 before-image 把目标表反向还原到执行前状态",
                ),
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
                action: ledger_types::PolicyAction::Write,
                fingerprint: destination(connection, &resolved.auth),
            }),
            write_back_plan,
        })
    }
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
        let (plan, _source, _target) = ledger_workspace::write_back::build_plan(
            &ctx.project_dir,
            &input.source,
            &input.connection_id,
            &input.target_table,
        )?;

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
                &ctx.project_dir,
                &input.connection_id,
                &ctx.connections,
                self.client.as_ref(),
                ctx.credentials.as_ref(),
            )?;
            let batch_dir =
                dataset::extraction_dir(&ctx.project_dir, src_conn, src_res, extraction_id)?;
            let snapshot_dir = format!(".ledger/write-back-snapshots/{extraction_id}");
            let preview = ledger_workspace::write_back::dry_run(
                self.client.as_ref(),
                &ledger_workspace::write_back::WriteBackParams {
                    connection: &resolved.connection,
                    auth: &resolved.auth,
                    plan: &plan,
                    batch_dir: &batch_dir,
                    snapshot_dir: Some(snapshot_dir),
                },
            )
            .await?;

            let pending = ledger_types::WriteBackPending {
                plan: plan.clone(),
                approved_preview: preview.clone(),
                source: input.source.clone(),
            };
            ledger_workspace::write_back::save_pending(&ctx.project_dir, extraction_id, &pending)?;

            let (text, truncated) = bounded_text(&json!({
                "plan": plan,
                "preview": preview,
                "mode": "dryRun",
                "note": "dry-run: review and correct match keys / column map in the approval card; nothing is written yet"
            }));
            return Ok(ToolResult {
                protocol: String::from(ledger_types::TOOL_PROTOCOL),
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

        // Rollback mode (ADR-027): reverse-rebuild the target from the
        // before-image of the most recent forward execute. Reads that
        // record for the plan, sends a Rollback pass to the connector, and
        // persists an independent rollback record linked by blood-lineage.
        if input.mode == WriteBackModeInput::Rollback {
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
            let forward = ledger_workspace::write_back::read_last_record(
                &ctx.project_dir,
                extraction_id,
            )?
            .ok_or_else(|| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "no forward execute record for extraction `{extraction_id}`; nothing to reverse"
                    ),
                )
            })?;
            if forward.is_rollback {
                return Err(data_error(
                    ErrorCode::InvalidRequest,
                    "the latest record is already a rollback; re-execute before rolling back again",
                ));
            }
            let resolved = access::resolve(
                &ctx.project_dir,
                &input.connection_id,
                &ctx.connections,
                self.client.as_ref(),
                ctx.credentials.as_ref(),
            )?;
            let batch_dir =
                dataset::extraction_dir(&ctx.project_dir, src_conn, src_res, extraction_id)?;
            let snapshot_dir = format!(".ledger/write-back-snapshots/{extraction_id}");
            let params = ledger_workspace::write_back::WriteBackParams {
                connection: &resolved.connection,
                auth: &resolved.auth,
                plan: &forward.plan,
                batch_dir: &batch_dir,
                snapshot_dir: Some(snapshot_dir),
            };
            let record = ledger_workspace::write_back::finalize_rollback(
                self.client.as_ref(),
                &params,
                extraction_id,
                &ctx.project_dir,
                extraction_id,
            )
            .await?;
            let (text, truncated) = bounded_text(&json!({
                "mode": "rollback",
                "reversed_run": extraction_id,
                "written_rows": record.written_rows,
                "record_path": format!(".ledger/write-back-runs/{extraction_id}/rollback-run.json"),
                "note": "target reverse-rebuilt from the before-image; review the rollback record",
            }));
            return Ok(ToolResult {
                protocol: String::from(ledger_types::TOOL_PROTOCOL),
                status: ToolStatus::Succeeded,
                error_code: None,
                error_message: None,
                artifact_path: None,
                bytes_in: 0,
                bytes_out: 0,
                content_hash: None,
                row_count: record.written_rows,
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
        let pending = ledger_workspace::write_back::read_pending(&ctx.project_dir, extraction_id)?
            .ok_or_else(|| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!("no pending approval snapshot for extraction `{extraction_id}`; run dryRun first"),
                )
            })?;

        // Resolve connection and credentials for the execute pass.
        let resolved = access::resolve(
            &ctx.project_dir,
            &input.connection_id,
            &ctx.connections,
            self.client.as_ref(),
            ctx.credentials.as_ref(),
        )?;
        let batch_dir =
            dataset::extraction_dir(&ctx.project_dir, src_conn, src_res, extraction_id)?;
        let snapshot_dir = format!(".ledger/write-back-snapshots/{extraction_id}");
        let params = ledger_workspace::write_back::WriteBackParams {
            connection: &resolved.connection,
            auth: &resolved.auth,
            plan: &pending.plan,
            batch_dir: &batch_dir,
            snapshot_dir: Some(snapshot_dir),
        };

        // Second gate: re-run dry-run, compare approved vs rerun breakdown.
        let outcome = ledger_workspace::write_back::execute_with_second_gate(
            self.client.as_ref(),
            &params,
            &pending.approved_preview,
        )
        .await?;

        let (written_rows, rerun_preview) = match outcome {
            ledger_workspace::write_back::SecondGateOutcome::Blocked {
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
                    protocol: String::from(ledger_types::TOOL_PROTOCOL),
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
            ledger_workspace::write_back::SecondGateOutcome::Executed {
                written_rows,
                rerun_preview,
            } => (written_rows, Some(rerun_preview)),
        };

        // Finalize (ADR-023): reconciliation + record construction +
        // persistence + pending cleanup all live in ledger-workspace;
        // the tool adapter only renders the result for the model.
        let record = ledger_workspace::write_back::finalize_execute(
            self.client.as_ref(),
            &params,
            &pending,
            written_rows,
            rerun_preview.expect("second gate Executed carries a rerun preview"),
            &ctx.project_dir,
            extraction_id,
        )
        .await?;

        let (text, truncated) = bounded_text(&json!({
            "mode": "execute",
            "written_rows": written_rows,
            "reconciliation": &record.reconciliation,
            "record_path": format!(".ledger/write-back-runs/{extraction_id}/run.json"),
            "note": match &record.reconciliation {
                Some(r) if r.matched => "execute completed; row-count reconciliation matched",
                Some(_r) => "execute completed but row-count reconciliation diverged; review the record",
                None => "execute completed; reconciliation could not be read (see record)",
            }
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
    use ledger_workspace::write_back::{draft_column_map, draft_match_keys};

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
                logical_type: ledger_types::LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("corrected_value"),
                logical_type: ledger_types::LogicalType::String,
                nullable: true,
            },
        ];
        let target = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_types::LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("value"),
                logical_type: ledger_types::LogicalType::String,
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
        let resource = ledger_types::Resource {
            resource: String::from("customers"),
            kind: ledger_types::ResourceKind::Table,
            write_mode: ledger_types::WriteMode::Replace,
            schema: None,
            primary_key: vec![String::from("customer_id")],
        };
        assert_eq!(draft_match_keys(&resource), vec!["customer_id"]);
    }
}
