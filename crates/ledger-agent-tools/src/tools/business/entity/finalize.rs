//! Finalizes an exploring task into its deliverable DAG (2026-12-01 spec,
//! decision D2=A): the agent calls `task.finalize` when the exploring-phase
//! dry-run previews have converged on a write-back the user accepted, and the
//! tool freezes that definition into an `analysis_dag` row and moves the task
//! `exploring` → `deliverable`.

use async_trait::async_trait;
use ledger_types::{DagWriteBack, DataSetRef, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeTaskInput {
    task_id: String,
    /// The single-step write-back definition to freeze.
    dag: DagWriteBack,
}

pub struct TaskFinalizeTool;

#[async_trait]
impl Tool for TaskFinalizeTool {
    fn name(&self) -> &'static str {
        "task.finalize"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "task.finalize",
                "description": "Freeze the exploring-phase write-back the user just accepted as the task's deliverable DAG and transition the task exploring -> deliverable. Call this only after the user has confirmed the dry-run preview; the frozen definition (source batch, target connection, target table, logical plan) is what every future deliverable task_run replays.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "taskId": {
                            "type": "string",
                            "description": "The exploring task to finalize (as returned by task.create)."
                        },
                        "dag": {
                            "type": "object",
                            "description": "The single-step write-back definition to freeze.",
                            "properties": {
                                "source": {
                                    "type": "object",
                                    "description": "The processed extraction batch (or backup) whose rows get written back.",
                                    "required": ["kind"],
                                    "properties": {
                                        "kind": { "type": "string", "enum": ["extractionBatch", "backup"] }
                                    }
                                },
                                "connectionId": {
                                    "type": "string",
                                    "description": "Target connection the write-back writes to."
                                },
                                "targetTable": {
                                    "type": "string",
                                    "description": "Target table name on the target connection."
                                },
                                "plan": {
                                    "type": "object",
                                    "description": "The logical plan (strategy, match keys, column map) as the user corrected it on the approval card.",
                                    "required": ["connectionId", "targetTable", "strategy", "matchKeys", "columnMap"],
                                    "properties": {
                                        "connectionId": { "type": "string" },
                                        "targetTable": { "type": "string" },
                                        "strategy": { "type": "string" },
                                        "matchKeys": { "type": "array", "items": { "type": "string" } },
                                        "columnMap": {
                                            "type": "array",
                                            "items": {
                                                "type": "object",
                                                "required": ["source", "target"],
                                                "properties": {
                                                    "source": { "type": "string" },
                                                    "target": { "type": "string" }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            "required": ["source", "connectionId", "targetTable", "plan"]
                        }
                    },
                    "required": ["taskId", "dag"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: FinalizeTaskInput = parse_args(args)?;
        // The frozen target must resolve to a configured connection so the
        // prepare-time approval card can show where the write-back lands.
        ctx.connection(&input.dag.connection_id)?;
        // The frozen source must be a deliver-capable dataset.
        match &input.dag.source {
            DataSetRef::ExtractionBatch { .. } | DataSetRef::Backup { .. } => {}
            _ => {
                return Err(ToolError::InvalidRequest(
                    "only an extraction batch or a backup can be the deliver source".to_string(),
                ));
            }
        }
        Ok(PreparedCall {
            tool: String::from("task.finalize"),
            target: format!(
                "{}::{}",
                input.dag.connection_id, input.dag.target_table
            ),
            category: ToolCategory::LocalWrite,
            summary: format!(
                "定稿任务「{}」的回写定义：{} → {}.{}",
                input.task_id,
                describe_source(&input.dag.source),
                input.dag.connection_id,
                input.dag.target_table
            ),
            impact: String::from(
                "将探索期通过的回写定义冻结为任务的定稿 DAG，任务状态由 exploring 迁移为 deliverable；不写入目标表",
            ),
            reversible: true,
            fields: vec![
                format!("任务：{}", input.task_id),
                format!("来源批次：{}", describe_source(&input.dag.source)),
                format!("目标连接：{}", input.dag.connection_id),
                format!("目标表：{}", input.dag.target_table),
                format!("策略：{:?}", input.dag.plan.strategy),
            ],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: FinalizeTaskInput = parse_args(args)?;
        let finalized = ledger_workspace::dag::finalize(&ctx.project_dir, &input.task_id, &input.dag)
            .map_err(|e| ToolError::InvalidRequest(e.to_string()))?;
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(format!(
                "任务「{}」已定稿为 deliverable：DAG {}（{} → {}.{}），之后可由用户从审批页发起真实执行。",
                input.task_id,
                finalized.dag.dag_id,
                describe_source(&input.dag.source),
                input.dag.connection_id,
                input.dag.target_table
            )),
            run: None,
            duration_ms: 0,
        })
    }
}

fn describe_source(source: &DataSetRef) -> String {
    match source {
        DataSetRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        DataSetRef::Backup { backup_id, .. } => format!("快照 {backup_id}"),
        DataSetRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
        DataSetRef::QueryResult { query_id, .. } => format!("查询结果 {query_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        ColumnSchema, Connection, ConnectionKind, DeliverColumnMap, LogicalType, WriteStrategy,
    };

    fn context(project_dir: &std::path::Path) -> ToolContext {
        // A configured connection profile so `ctx.connection("conn")` resolves.
        let mut file = ledger_workspace::config::ConnectionsFile::default();
        file.connections.push(Connection {
            connection_id: String::from("conn"),
            label: String::from("fake"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::from("memory"),
            credential_ref: String::new(),
            transport: Default::default(),
        });
        ledger_workspace::config::save_connections(project_dir, &file).expect("connections");
        ToolContext::load(
            project_dir,
            &project_dir.join("global"),
            &project_dir.join("models.json"),
            "finalize-test",
            std::sync::Arc::new(ledger_workspace::credentials::MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("tool context")
    }

    /// Seeds an exploring task row directly in ledger.db; the old
    /// `workbench::tasks::add` wrapper was removed in ADR-028.
    fn seed_task(project_dir: &std::path::Path, task_id: &str) {
        let task_id = task_id.to_string();
        ledger_db::run_sync(project_dir, move |pool| {
            let task_id = task_id.clone();
            Box::pin(async move {
                ledger_db::insert_task(
                    &pool,
                    &ledger_db::TaskRow {
                        task_id,
                        name: String::from("monthly"),
                        command: String::from("python3 report.py"),
                        network: String::from("disabled"),
                        origin_run_id: String::from("run-1"),
                        analysis_spec: None,
                        status: String::from("exploring"),
                        created_at: ledger_workspace::store::now(),
                    },
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .expect("seed task");
    }

    fn arguments(task_id: &str, dag: &DagWriteBack) -> String {
        json!({ "taskId": task_id, "dag": dag }).to_string()
    }

    fn sample_dag() -> DagWriteBack {
        DagWriteBack {
            source: DataSetRef::ExtractionBatch {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
                extraction_id: String::from("batch-1"),
            },
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            plan: ledger_types::DeliverPlan {
                connection_id: String::from("conn"),
                target_table: String::from("public.customers"),
                strategy: WriteStrategy::UpdateListed,
                match_keys: vec![String::from("id")],
                column_map: vec![DeliverColumnMap {
                    source: String::from("name"),
                    target: String::from("name"),
                }],
            },
        }
    }

    #[test]
    fn draft_column_map_matches_same_named_columns_only() {
        // Guard: the draft rules live in ledger-workspace::deliver; keep
        // the same-named correspondence honest.
        let source = vec![ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        }];
        let target = vec![ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        }];
        let map = ledger_workspace::deliver::draft_column_map(&source, &target);
        assert_eq!(map.len(), 1);
    }

    #[tokio::test]
    async fn finalize_transitions_exploring_task_and_stores_dag() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        let plan = registry
            .plan(
                "task.finalize",
                &arguments("task-1", &sample_dag()),
                &ctx,
            )
            .expect("plan");
        assert!(!plan.prepared().permanent_allowed);

        let result = plan.execute(&ctx, "call-finalize").await;
        assert_eq!(result.status, ToolStatus::Succeeded);

        let loaded = ledger_workspace::dag::load_finalized(project_dir, "task-1")
            .expect("load")
            .expect("dag present");
        assert_eq!(loaded, sample_dag());

        // The task row itself must have transitioned to `deliverable`.
        let status = ledger_db::run_sync(project_dir, |pool| {
            Box::pin(async move {
                let task = ledger_db::get_task(&pool, "task-1")
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                    .expect("task row present");
                Ok::<String, ledger_db::DbError>(task.status)
            })
        })
        .expect("read task status");
        assert_eq!(status, "deliverable");
    }

    #[tokio::test]
    async fn finalize_rejects_unknown_task_and_non_deliver_source() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        // Unknown task id.
        assert!(registry
            .plan(
                "task.finalize",
                &arguments("missing", &sample_dag()),
                &ctx,
            )
            .is_ok()); // prepare only validates shape; execute rejects.
        let result = registry
            .plan("task.finalize", &arguments("missing", &sample_dag()), &ctx)
            .expect("plan")
            .execute(&ctx, "call-missing")
            .await;
        assert_eq!(result.status, ToolStatus::Failed);

        // Non-deliver source fails at prepare time.
        let bad = DagWriteBack {
            source: DataSetRef::ProjectFile {
                path: String::from("x.parquet"),
                sha256: String::from("abc"),
            },
            ..sample_dag()
        };
        assert!(registry
            .plan("task.finalize", &arguments("task-1", &bad), &ctx)
            .is_err());
    }
}
