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
            deliver_task_run_id: None,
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
            }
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
        let context = ledger_workspace::deliver::DeliverContext {
            connection: &resolved.connection,
            auth: &resolved.auth,
            plan: &plan,
            rows_dir: &rows_dir,
            project_dir: &ctx.project_dir,
        };

        if input.mode == DeliverModeInput::DryRun {
            // Dry-run is the first gate: actually send the pass to the
            // connector host, capture the row impact, and persist it as a
            // task_run row with `phase = deliverable` and `status =
            // awaiting_confirmation`. The approval card reads this row
            // (not a pending JSON file) to render its resident preview.
            let preview = ledger_workspace::deliver::dry_run(
                self.client.as_ref(),
                &context,
                &ledger_workspace::deliver::DryRunOptions { should_backup: true },
            )
            .await?;

            let task_run_id = ledger_parquet_catalog::new_record_id();
            persist_pending_task_run(
                &ctx.project_dir,
                &task_run_id,
                &plan,
                &input.source,
                &preview,
            )?;

            let (text, truncated) = bounded_text(&json!({
                "task_run_id": task_run_id,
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

        // Execute mode: read the awaiting_confirmation task_run row by id,
        // run the second gate (N == M), and — if it passes — execute and
        // update the same row to `completed`. The caller (approval card)
        // must pass `taskRunId` in the source DataSetRef extension or as a
        // sibling field on the input; since DeliverInput.source is a
        // DataSetRef and cannot carry the task_run id, we require the id
        // here as an additional input field.
        let task_run_id = extract_task_run_id(&input)?;

        // Load the approval snapshot from ledger.db (not a pending file).
        let row = load_pending_task_run(&ctx.project_dir, &task_run_id)?;
        let approved: ledger_types::RowImpact = serde_json::from_value(
            row.approved_row_impact.clone().ok_or_else(|| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!("task_run `{task_run_id}` has no approved row impact; run dryRun first"),
                )
            })?,
        )
        .map_err(|e| data_error(ErrorCode::Internal, format!("decode approved row impact: {e}")))?;
        let frozen_plan: ledger_types::DeliverPlan = serde_json::from_value(
            row.plan.clone().ok_or_else(|| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!("task_run `{task_run_id}` has no frozen plan"),
                )
            })?,
        )
        .map_err(|e| data_error(ErrorCode::Internal, format!("decode frozen plan: {e}")))?;
        // Replay the frozen plan, not the freshly built one — TR-4.2.
        let frozen_context = ledger_workspace::deliver::DeliverContext {
            connection: context.connection,
            auth: context.auth,
            plan: &frozen_plan,
            rows_dir: context.rows_dir,
            project_dir: context.project_dir,
        };

        // Second gate: re-run dry-run, compare approved vs rerun breakdown.
        let outcome = ledger_workspace::deliver::execute_with_second_gate(
            self.client.as_ref(),
            &frozen_context,
            &ledger_workspace::deliver::DryRunOptions { should_backup: true },
            &approved,
        )
        .await?;

        let (written_rows, rerun_row_impact) = match outcome {
            ledger_workspace::deliver::SecondGateOutcome::Blocked {
                approved,
                rerun,
                drifted_fields,
            } => {
                // Status stays `awaiting_confirmation` so the user can
                // re-approve with the corrected plan.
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
                rerun_row_impact,
            } => (written_rows, rerun_row_impact),
        };

        // Finalize (ADR-023 + ADR-029 2026-12-01): reconciliation + record
        // construction + task_run status update to `completed` all live in
        // ledger-workspace; the tool adapter only renders the result.
        let record = ledger_workspace::deliver::finalize_execute(
            self.client.as_ref(),
            &frozen_context,
            &task_run_id,
            written_rows,
            &approved,
            rerun_row_impact,
            &ctx.project_dir,
        )
        .await?;

        let (text, truncated) = bounded_text(&json!({
            "mode": "execute",
            "written_rows": written_rows,
            "reconciliation": &record.reconciliation,
            "record_ref": format!("ledger.db.task_run:{task_run_id}"),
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

/// Persists the approval basis as a task_run row in ledger.db.
///
/// The approval card reads this row (`phase=deliverable,
/// status=awaiting_confirmation`) instead of a pending JSON file — the
/// pending-file path is retired in the 2026-12-01 design finalization.
fn persist_pending_task_run(
    project_dir: &std::path::Path,
    task_run_id: &str,
    plan: &ledger_types::DeliverPlan,
    source: &ledger_types::DataSetRef,
    row_impact: &ledger_types::RowImpact,
) -> Result<(), ToolError> {
    let plan_value = serde_json::to_value(plan)
        .map_err(|e| ToolError::InvalidRequest(format!("encode plan: {e}")))?;
    let source_value = serde_json::to_value(source)
        .map_err(|e| ToolError::InvalidRequest(format!("encode source: {e}")))?;
    let row_impact_value = serde_json::to_value(row_impact)
        .map_err(|e| ToolError::InvalidRequest(format!("encode row impact: {e}")))?;
    let task_run_id_owned = task_run_id.to_string();
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let row = ledger_db::TaskRunRow {
            task_run_id: task_run_id_owned.clone(),
            task_id: None,
            phase: "deliverable".to_string(),
            status: "awaiting_confirmation".to_string(),
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: chrono_now(),
            finished_at: None,
            error_code: None,
            flow_name: None,
            script_hash: None,
            param_hash: None,
            requires_review: None,
            result_ref: None,
            result_hash: None,
            schema: None,
            row_count: None,
            semantic_hash: None,
            evidence_ref: None,
            evidence_hash: None,
            review_counts: None,
            plan: Some(plan_value),
            approved_row_impact: Some(row_impact_value),
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            source_dag_id: None,
            source_ref: Some(source_value),
        };
        Box::pin(async move {
            ledger_db::insert_task_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| ToolError::InvalidRequest(format!("ledger.db: {e}")))
}

fn chrono_now() -> String {
    // ledger-workspace::store::now() uses chrono; reuse that for consistency.
    ledger_workspace::store::now()
}

/// Loads a task_run row by id, asserting it is an awaiting_confirmation
/// deliverable row ready for the second gate.
fn load_pending_task_run(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<ledger_db::TaskRunRow, ToolError> {
    let task_run_id_owned = task_run_id.to_string();
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            let row = ledger_db::get_task_run(&pool, &task_run_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("task_run `{task_run_id}` not found"))
                })?;
            if row.phase != "deliverable" || row.status != "awaiting_confirmation" {
                return Err(ledger_db::DbError::Other(format!(
                    "task_run `{task_run_id}` is in phase `{}` / status `{}`, not awaiting_confirmation",
                    row.phase, row.status
                )));
            }
            Ok(row)
        })
    })
    .map_err(|e| ToolError::InvalidRequest(format!("ledger.db: {e}")))
}

/// Extracts the task_run id from the deliver input. Until the approval card
/// passes it as a top-level field on `DeliverInput`, we read it out of the
/// DataSetRef.extraction_id slot (the approval card sets this to the
/// task_run id when it re-invokes execute).
fn extract_task_run_id(input: &DeliverInput) -> Result<String, ToolError> {
    match &input.source {
        DataSetRef::ExtractionBatch { extraction_id, .. } => Ok(extraction_id.clone()),
        DataSetRef::Backup { backup_id, .. } => Ok(backup_id.clone()),
        other => Err(data_error(
            ErrorCode::InvalidRequest,
            format!("cannot derive task_run id from source `{other:?}`"),
        )),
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
