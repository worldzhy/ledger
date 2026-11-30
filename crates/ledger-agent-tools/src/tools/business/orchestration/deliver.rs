use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{DataSetRef, ToolCategory, ToolResult, ToolStatus};
#[cfg(test)]
use ledger_types::ColumnSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ToolError;
use ledger_workspace::dataset;

use super::*;

/// Which pass of a deliver run one `data.deliver` call initiates
/// (ADR-019 decision four).
///
/// `dryRun` is the first gate: the host reports how many rows the operation
/// would touch and captures the before-image snapshot, without mutating the
/// target. `execute` runs only after the user approves the dry-run preview
/// and the second gate (N == M) clears — this tool itself never executes; the
/// control plane re-runs dry-run and only then sends execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliverModeInput {
    DryRun,
    Execute,
}

/// Input of `data.deliver` (ADR-019 decision one).
///
/// Symmetric with `data.extract`: extract pulls rows from an external
/// connection into the workspace; deliver pushes a processed batch from
/// the workspace back to an external target table. The tool builds the logical
/// plan (match keys, column map) and — on `dryRun` — returns it as the approval
/// basis; `execute` is gated downstream by the control plane.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverInput {
    /// The processed batch whose rows get written back.
    pub source: DataSetRef,
    /// Target connection the plan writes to.
    pub connection_id: String,
    /// Target table name on the target connection (must exist in the
    /// connection's catalog so the constrained dropdown has real columns).
    pub target_table: String,
    /// Which pass this call initiates.
    pub mode: DeliverModeInput,
}

impl DeliverInput {
    pub(super) fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let resolved = resolve(ctx, client, &self.connection_id)?;
        let connection = &resolved.connection;
        let mode_label = match self.mode {
            DeliverModeInput::DryRun => String::from("预检（dry-run）"),
            DeliverModeInput::Execute => String::from("执行（execute）"),
        };
        // The approval card edits the draft plan in place (match keys, column
        // map) before re-running dry-run. Build it at prepare time so the
        // structured plan rides on ApprovalRequest; execute passes stay
        // plan-less because the frozen task snapshot is the source of truth.
        let deliver_plan = match self.mode {
            DeliverModeInput::DryRun => Some(
                ledger_workspace::deliver::build_plan(
                    &ctx.project_dir,
                    &self.source,
                    &self.connection_id,
                    &self.target_table,
                )?
                .0,
            ),
            DeliverModeInput::Execute => None,
        };
        Ok(PreparedCall {
            tool: String::from("data.deliver"),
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
                DeliverModeInput::DryRun => String::from(
                    "仅预检影响行数并生成回写计划草稿，不写入目标表；经审批确认后才进入执行",
                ),
                DeliverModeInput::Execute => {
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
            // Every deliver pass is an outbound mutation; the approval gate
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
            deliver_plan,
            deliver_source: Some(self.source.clone()),
        })
    }
}

pub struct DataDeliverTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataDeliverTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataDeliverTool {
    fn name(&self) -> &'static str {
        "data.deliver"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.deliver",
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
        let input: DeliverInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DeliverInput = parse_args(args)?;
        let (plan, _source, _target) = ledger_workspace::deliver::build_plan(
            &ctx.project_dir,
            &input.source,
            &input.connection_id,
            &input.target_table,
        )?;

        // Dry-run is the first gate: actually send the pass to the connector
        // host, capture the affected-rows preview, and persist it as the
        // approval snapshot (plan + preview + source batch). The approval
        // card then reads this N to render its resident preview block.
        if input.mode == DeliverModeInput::DryRun {
            // ADR-032 decision 2: the deliver source may be either a fresh
            // extraction batch (normal write-back) or a backup blob (restore).
            // A restore is just a deliver whose input is a previously captured
            // backup; it still flows through the same channel.
            match &input.source {
                DataSetRef::ExtractionBatch { .. } | DataSetRef::Backup { .. } => {}
                _ => {
                    return Err(data_error(
                        ErrorCode::InvalidRequest,
                        "only an extraction batch or a backup can be the deliver source",
                    ));
            };
            let resolved = access::resolve(
                &ctx.project_dir,
                &input.connection_id,
                &ctx.connections,
                self.client.as_ref(),
                ctx.credentials.as_ref(),
            )?;
            // ADR-032: resolve the extraction batch via the catalog; the blob
            // store is content-addressed and the catalog owns the layout.
            let rows_dir = dataset::resolve_data_set_ref(&ctx.project_dir, &input.source)?;
            let preview = ledger_workspace::deliver::dry_run(
                self.client.as_ref(),
                &ledger_workspace::deliver::DeliverContext {
                    connection: &resolved.connection,
                    auth: &resolved.auth,
                    plan: &plan,
                    rows_dir: &rows_dir,
                    project_dir: &ctx.project_dir,
                },
                &ledger_workspace::deliver::DryRunOptions { should_backup: true },
            )
            .await?;

            let pending = ledger_types::DeliverPending {
                plan: plan.clone(),
                approved_preview: preview.clone(),
                source: input.source.clone(),
            };
            ledger_workspace::deliver::save_pending(&ctx.project_dir, extraction_id, &pending)?;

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

        // Execute mode: read the pending snapshot, run the second gate
        // (N == M), and — if it passes — execute and fold the result into
        // a RunRecord.apply. This is the real execution path, not a
        // plan-less placeholder anymore.
        let DataSetRef::ExtractionBatch {
            connection_id: _src_conn,
            resource: _src_res,
            extraction_id,
        } = &input.source
        else {
            return Err(data_error(
                ErrorCode::InvalidRequest,
                "only an extraction batch can be the deliver source today",
            ));
        };

        // Read the approval snapshot (the frozen plan + approved N).
        let pending = ledger_workspace::deliver::read_pending(&ctx.project_dir, extraction_id)?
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
        // ADR-032: resolve the extraction batch via the catalog.
        let rows_dir = dataset::resolve_data_set_ref(&ctx.project_dir, &input.source)?;
        let context = ledger_workspace::deliver::DeliverContext {
            connection: &resolved.connection,
            auth: &resolved.auth,
            plan: &pending.plan,
            rows_dir: &rows_dir,
            project_dir: &ctx.project_dir,
        };

        // Second gate: re-run dry-run, compare approved vs rerun breakdown.
        let outcome = ledger_workspace::deliver::execute_with_second_gate(
            self.client.as_ref(),
            &context,
            &ledger_workspace::deliver::DryRunOptions { should_backup: true },
            &pending.approved_preview,
        )
        .await?;

        let (written_rows, rerun_preview) = match outcome {
            ledger_workspace::deliver::SecondGateOutcome::Blocked {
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
            ledger_workspace::deliver::SecondGateOutcome::Executed {
                written_rows,
                rerun_preview,
            } => (written_rows, Some(rerun_preview)),
        };

        // Finalize (ADR-023): reconciliation + record construction +
        // persistence + pending cleanup all live in ledger-workspace;
        // the tool adapter only renders the result for the model.
        let record = ledger_workspace::deliver::finalize_execute(
            self.client.as_ref(),
            &context,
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
            "record_ref": format!("ledger.db.apply_run:{extraction_id}"),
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
    use ledger_workspace::deliver::{draft_column_map, draft_match_keys};

    #[test]
    fn apply_tool_is_registered() {
        let builtin = crate::tools::Registry::builtin();
        assert!(builtin.get("data.deliver").is_some());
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
