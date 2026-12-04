//! Finalizes an exploring task into its deliverable DAG (2026-12-01 spec,
//! decision D2=A): the agent calls `task.finalize` when the exploring-phase
//! dry-run previews have converged on a delivery the user accepted, and the
//! tool freezes that graph into the task's `dag` column and moves the task
//! `exploring` → `deliverable`.

use async_trait::async_trait;
use ledger_types::{
    DatasetRef, DeliverPlan, InputPort, TaskGraph, ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeTaskInput {
    task_id: String,
    /// The candidate graph (nodes + edges) to freeze as the task's DAG.
    ///
    /// Named `dag` to match the schema property, the `task_run.dag` column and
    /// the "finalize the DAG" wording the model sees.
    dag: TaskGraph,
}

/// Extracts the single load node's delivery plan and input dataset from a
/// graph, for prepare-time validation and summary. Mirrors
/// `ledger_workspace::dag::load_node_delivery`.
fn graph_delivery(graph: &TaskGraph) -> Result<(&DeliverPlan, DatasetRef), ToolError> {
    let mut loads = graph.nodes.iter().filter_map(|n| match n {
        ledger_types::GraphNode::Load(c) => Some(c),
        _ => None,
    });
    let load = loads
        .next()
        .ok_or_else(|| ToolError::InvalidRequest("graph has no load node".to_string()))?;
    if loads.next().is_some() {
        return Err(ToolError::InvalidRequest(
            "graph has more than one load node; multi-load graphs are not supported yet"
                .to_string(),
        ));
    }
    let dataset = match &load.input {
        InputPort::Dataset { dataset } => dataset.clone(),
        InputPort::Upstream { from_node } => {
            let upstream = graph
                .nodes
                .iter()
                .find(|n| n.node_id() == from_node)
                .ok_or_else(|| {
                    ToolError::InvalidRequest(format!(
                        "load node's Upstream input references unknown node `{from_node}`"
                    ))
                })?;
            let dataset_ref = match upstream {
                ledger_types::GraphNode::Extract(c) => c.output.dataset_ref.clone(),
                ledger_types::GraphNode::Transform(c) => c.output.dataset_ref.clone(),
                ledger_types::GraphNode::Load(_) => None,
            };
            dataset_ref.ok_or_else(|| {
                ToolError::InvalidRequest(format!(
                    "load node's Upstream input `{from_node}` has no bound dataset_ref"
                ))
            })?
        }
    };
    Ok((&load.delivery, dataset))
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
                "description": "Freeze the exploring-phase delivery the user just accepted as the task's deliverable DAG and transition the task exploring -> deliverable. Call this only after the user has confirmed the dry-run preview; the frozen graph is what every future deliverable task_run replays.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "taskId": {
                            "type": "string",
                            "description": "The exploring task to finalize, by task id from the task list."
                        },
                        "dag": {
                            "type": "object",
                            "description": "The finalized DAG graph (nodes + edges) to freeze.",
                            "properties": {
                                "nodes": {
                                    "type": "array",
                                    "description": "Graph nodes: extract (source), transform (middle), load (sink)."
                                },
                                "edges": {
                                    "type": "array",
                                    "description": "Directed edges between nodes."
                                }
                            },
                            "required": ["nodes", "edges"]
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
        let (plan, dataset) = graph_delivery(&input.dag)?;
        // The frozen target must resolve to a configured connection so the
        // prepare-time approval card can show where the delivery lands.
        ctx.connection(&plan.connection_id)?;
        // The frozen dataset must be a deliver-capable dataset.
        match &dataset {
            DatasetRef::ExtractionBatch { .. } | DatasetRef::Backup { .. } => {}
            _ => {
                return Err(ToolError::InvalidRequest(
                    "only an extraction batch or a backup can be the deliver dataset".to_string(),
                ));
            }
        }
        Ok(PreparedCall {
            tool: String::from("task.finalize"),
            target: format!(
                "{}::{}",
                plan.connection_id, plan.target_table
            ),
            category: ToolCategory::LocalWrite,
            summary: format!(
                "定稿任务「{}」的交付定义：{} → {}.{}",
                input.task_id,
                describe_dataset(&dataset),
                plan.connection_id,
                plan.target_table
            ),
            impact: String::from(
                "将探索期通过的交付定义冻结为任务的定稿 DAG，任务状态由 exploring 迁移为 deliverable；不写入目标表",
            ),
            reversible: true,
            fields: vec![
                format!("任务：{}", input.task_id),
                format!("数据集：{}", describe_dataset(&dataset)),
                format!("目标连接：{}", plan.connection_id),
                format!("目标表：{}", plan.target_table),
                format!("策略：{:?}", plan.strategy),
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
        let (plan, dataset) = graph_delivery(&input.dag)?;
        ledger_workspace::dag::finalize(&ctx.project_dir, &input.task_id, &input.dag)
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
                "任务「{}」已定稿为 deliverable：{} → {}.{}，之后可由用户从审批页发起真实执行。",
                input.task_id,
                describe_dataset(&dataset),
                plan.connection_id,
                plan.target_table
            )),
            run: None,
            duration_ms: 0,
        })
    }
}

fn describe_dataset(source: &DatasetRef) -> String {
    match source {
        DatasetRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        DatasetRef::Backup { backup_id, .. } => format!("快照 {backup_id}"),
        DatasetRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
        DatasetRef::QueryResult { query_id, .. } => format!("查询结果 {query_id}"),
        DatasetRef::TransformResult { transform_id, .. } => format!("变换结果 {transform_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        ColumnSchema, Connection, ConnectionKind, ConnectorSource, DeliverColumnMap, DeliverPlan,
        ExtractNodeConfig, GraphEdge, GraphNode, LoadNodeConfig, LogicalType, OutputPort,
        TransformNodeConfig, TransformSpec, WriteStrategy,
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
                        dag: None,
                        status: String::from("exploring"),
                        created_at: String::from("2026-12-01T00:00:00Z"),
                    },
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .expect("seed task");
    }

    fn arguments(task_id: &str, graph: &TaskGraph) -> String {
        json!({ "taskId": task_id, "dag": graph }).to_string()
    }

    fn sample_plan() -> DeliverPlan {
        DeliverPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![DeliverColumnMap {
                source: String::from("name"),
                target: String::from("name"),
            }],
        }
    }

    fn sample_dataset() -> DatasetRef {
        DatasetRef::ExtractionBatch {
            connection_id: String::from("conn"),
            resource: String::from("public.customers"),
            extraction_id: String::from("batch-1"),
        }
    }

    /// Two-node graph: extract → load.
    fn sample_graph() -> TaskGraph {
        let dataset = sample_dataset();
        let plan = sample_plan();
        TaskGraph {
            nodes: vec![
                GraphNode::Extract(ExtractNodeConfig {
                    id: String::from("extract-1"),
                    connector: ConnectorSource::Connector {
                        connection_id: String::from("conn"),
                        resource: String::from("public.customers"),
                    },
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: Some(dataset.clone()),
                    },
                }),
                GraphNode::Load(LoadNodeConfig {
                    id: String::from("load-1"),
                    input: InputPort::Upstream {
                        from_node: String::from("extract-1"),
                    },
                    delivery: plan,
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("load-1"),
            }],
        }
    }

    #[test]
    fn draft_column_map_matches_same_named_columns_only() {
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
            .plan("task.finalize", &arguments("task-1", &sample_graph()), &ctx)
            .expect("plan");
        assert!(!plan.prepared().permanent_allowed);

        let result = plan.execute(&ctx, "call-finalize").await;
        assert_eq!(result.status, ToolStatus::Succeeded);

        let loaded = ledger_workspace::dag::load_finalized(project_dir, "task-1")
            .expect("load")
            .expect("dag present");
        assert_eq!(loaded, sample_graph());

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
    async fn finalize_rejects_unknown_task_and_non_deliver_dataset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        // Unknown task id — execute rejects (prepare only validates shape).
        assert!(registry
            .plan(
                "task.finalize",
                &arguments("missing", &sample_graph()),
                &ctx,
            )
            .is_ok());
        let result = registry
            .plan(
                "task.finalize",
                &arguments("missing", &sample_graph()),
                &ctx,
            )
            .expect("plan")
            .execute(&ctx, "call-missing")
            .await;
        assert_eq!(result.status, ToolStatus::Failed);

        // Non-deliver dataset fails at prepare time (load node's InputPort
        // must reference an extraction batch or backup).
        let mut bad = sample_graph();
        if let GraphNode::Load(c) = &mut bad.nodes[1] {
            c.input = InputPort::Dataset {
                dataset: DatasetRef::ProjectFile {
                    path: String::from("x.parquet"),
                    sha256: String::from("abc"),
                },
            };
            bad.edges.clear();
        }
        assert!(registry
            .plan("task.finalize", &arguments("task-1", &bad), &ctx)
            .is_err());
    }

    /// Guard: a transform construct is still importable for future use.
    #[test]
    fn transform_constructs_compile() {
        let _t = TransformNodeConfig {
            id: "t".into(),
            input: InputPort::Upstream {
                from_node: "e".into(),
            },
            transform: TransformSpec::Sql {
                query: "SELECT 1".into(),
            },
            requires_review: false,
            output: OutputPort {
                name: "main".into(),
                dataset_ref: None,
            },
        };
    }

    /// Guards NRM-04a: the published schema requires `dag`, so the decoder
    /// must accept exactly that key and reject the old `graph` spelling.
    #[test]
    fn schema_field_name_matches_decoder() {
        let schema = TaskFinalizeTool.schema();
        let required = schema["function"]["parameters"]["required"]
            .as_array()
            .expect("required array");
        assert!(required.iter().any(|field| field == "dag"));

        let dag = json!({ "nodes": [], "edges": [] });
        let accepted: Result<FinalizeTaskInput, _> =
            parse_args(&json!({ "taskId": "task-1", "dag": dag.clone() }));
        assert!(accepted.is_ok());
        let rejected: Result<FinalizeTaskInput, _> =
            parse_args(&json!({ "taskId": "task-1", "graph": dag }));
        assert!(rejected.is_err());
    }
}
