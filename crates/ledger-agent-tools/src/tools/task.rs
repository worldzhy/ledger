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
use crate::error::{ErrorCode, ToolError};

fn current_task(ctx: &ToolContext) -> Result<ledger_db::TaskRow, ToolError> {
    ledger_workspace::task::for_session(&ctx.project_dir, &ctx.session_id)?.ok_or_else(|| {
        ToolError::InvalidRequest(format!(
            "session `{}` is not linked to a task",
            ctx.session_id
        ))
    })
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FinalizeTaskInput {
    expected_description_revision: i64,
    /// The candidate graph (nodes + edges) to freeze as the task's DAG.
    ///
    /// Named `dag` to match the schema property, the `task_run.dag` column and
    /// the "finalize the DAG" wording the model sees.
    dag: TaskGraph,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateTaskDescriptionInput {
    description: String,
    expected_description_revision: i64,
}

/// What the load node delivers. A fresh graph has not run yet, so an
/// `Upstream` input has no bound dataset hash at freeze time; the executor
/// binds the real `TransformResult` when the node runs.
enum DeliverySource {
    Dataset(DatasetRef),
    Node(String),
}

/// Extracts the single load node's delivery plan and display source from a
/// graph. Acceptance rules live in
/// [`ledger_workspace::dag::validate_load_nodes_for_finalize`]; this helper is
/// summary-only and therefore tolerates an unbound upstream node.
fn graph_delivery(graph: &TaskGraph) -> Result<Option<(&DeliverPlan, DeliverySource)>, ToolError> {
    let mut loads = graph.nodes.iter().filter_map(|n| match n {
        ledger_types::GraphNode::Load(c) => Some(c),
        _ => None,
    });
    let Some(load) = loads.next() else {
        return Ok(None);
    };
    if loads.next().is_some() {
        return Err(ToolError::InvalidRequest(
            "graph has more than one load node; multi-load graphs are not supported yet"
                .to_string(),
        ));
    }
    let source = match &load.input {
        InputPort::Dataset { dataset } => DeliverySource::Dataset(dataset.clone()),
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
            match dataset_ref {
                Some(dataset) => DeliverySource::Dataset(dataset),
                None => DeliverySource::Node(from_node.clone()),
            }
        }
    };
    Ok(Some((&load.delivery, source)))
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
                "description": "Freeze the exploring-phase delivery the user just accepted as the task's deliverable DAG and transition the task exploring -> deliverable. Call this only after the user has confirmed the dry-run preview; the frozen graph is what every future deliverable task_run replays. Imported files use DatasetRef kind importedFile with importedFileId and sha256; Python transform nodes reference an immutable registered script by scriptHash.",
                "parameters": schemars::schema_for!(FinalizeTaskInput)
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: FinalizeTaskInput = parse_args(args)?;
        let task = current_task(ctx)?;
        let delivery = graph_delivery(&input.dag)?;
        ledger_workspace::dag::validate_load_nodes_for_finalize(&input.dag)
            .map_err(|e| ToolError::InvalidRequest(e.to_string()))?;
        let (target, summary, fields) = match &delivery {
            Some((plan, source)) => {
                // A sink target must resolve to a configured connection so the
                // prepare-time approval card can show where delivery lands.
                ctx.connection(&plan.connection_id)?;
                (
                    format!("{}::{}", plan.connection_id, plan.target_table),
                    format!(
                        "定稿任务「{}」的交付定义：{} → {}.{}",
                        task.task_id,
                        describe_source(source),
                        plan.connection_id,
                        plan.target_table
                    ),
                    vec![
                        format!("任务：{}", task.task_id),
                        format!("数据集：{}", describe_source(source)),
                        format!("目标连接：{}", plan.connection_id),
                        format!("目标表：{}", plan.target_table),
                        format!("策略：{:?}", plan.strategy),
                    ],
                )
            }
            None => (
                task.task_id.clone(),
                format!("定稿任务「{}」的 DAG（无交付节点）", task.task_id),
                vec![
                    format!("任务：{}", task.task_id),
                    String::from("图形态：无 load，产物由 extract/transform 节点承载"),
                ],
            ),
        };
        Ok(PreparedCall {
            tool: String::from("task.finalize"),
            target,
            category: ToolCategory::LocalWrite,
            summary,
            impact: String::from(
                "将探索期通过的 DAG 冻结为任务定稿，任务状态由 exploring 迁移为 deliverable；不写入外部目标表",
            ),
            reversible: true,
            fields,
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
        let task = current_task(ctx)?;
        let delivery = graph_delivery(&input.dag)?;
        ledger_workspace::dag::finalize(
            &ctx.project_dir,
            &task.task_id,
            &input.dag,
            input.expected_description_revision,
        )
        .map_err(ToolError::from)?;
        let message = match &delivery {
            Some((plan, source)) => format!(
                "任务「{}」已定稿为 deliverable：{} → {}.{}，之后可由用户从审批页发起真实执行。",
                task.task_id,
                describe_source(source),
                plan.connection_id,
                plan.target_table
            ),
            None => format!(
                "任务「{}」已定稿为 deliverable；该图无 load 节点，运行产物由 extract/transform 节点承载。",
                task.task_id
            ),
        };
        Ok(text_result(message))
    }
}

pub struct TaskUpdateDescriptionTool;

#[async_trait]
impl Tool for TaskUpdateDescriptionTool {
    fn name(&self) -> &'static str {
        "task.update_description"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "task.update_description",
                "description": "Replace the current session task's Markdown intent after confirmed facts change. Preserve existing intent, do not append chat summaries or run logs, and never modify the DAG. Use the description revision from the system prompt.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "description": {
                            "type": "string",
                            "maxLength": ledger_workspace::task::MAX_TASK_DESCRIPTION_CHARS,
                            "description": "The complete current Markdown task definition, not a fragment or conversation summary."
                        },
                        "expectedDescriptionRevision": {
                            "type": "integer",
                            "description": "The description revision this full-document update is based on."
                        }
                    },
                    "required": ["description", "expectedDescriptionRevision"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn approval_required(&self) -> bool {
        false
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let _: UpdateTaskDescriptionInput = parse_args(args)?;
        let task = current_task(ctx)?;
        Ok(PreparedCall {
            tool: String::from("task.update_description"),
            target: task.task_id.clone(),
            category: ToolCategory::LocalWrite,
            summary: format!("更新任务「{}」的 Markdown 描述", task.task_id),
            impact: String::from("仅更新任务意图并使旧 DAG 确认失效；不修改 DAG，不执行运行"),
            reversible: true,
            fields: vec![format!("任务：{}", task.task_id)],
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
        let input: UpdateTaskDescriptionInput = parse_args(args)?;
        let task = current_task(ctx)?;
        match ledger_workspace::task::update_description(
            &ctx.project_dir,
            &task.task_id,
            &input.description,
            input.expected_description_revision,
        ) {
            Ok(updated) => Ok(text_result(
                json!({
                    "taskId": updated.task_id,
                    "description": updated.description,
                    "descriptionRevision": updated.description_revision,
                    "dagDescriptionRevision": updated.dag_description_revision,
                    "status": updated.status,
                })
                .to_string(),
            )),
            Err(error) if error.error_code() == ErrorCode::WriteConflict => {
                let latest = current_task(ctx)?;
                let mut outcome = ToolResult::failed(
                    ErrorCode::WriteConflict,
                    format!(
                        "task `{}` changed concurrently; merge with the latest description and retry with its revision",
                        latest.task_id
                    ),
                    0,
                );
                outcome.text = Some(
                    json!({
                        "taskId": latest.task_id,
                        "description": latest.description,
                        "descriptionRevision": latest.description_revision,
                        "dagDescriptionRevision": latest.dag_description_revision,
                        "status": latest.status,
                    })
                    .to_string(),
                );
                Ok(outcome)
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn text_result(text: String) -> ToolResult {
    ToolResult {
        protocol: String::from(ledger_types::TOOL_PROTOCOL),
        status: ToolStatus::Succeeded,
        error_code: None,
        error_message: None,
        artifact_path: None,
        dataset: None,
        bytes_in: 0,
        bytes_out: 0,
        content_hash: None,
        row_count: None,
        columns: Vec::new(),
        truncated: false,
        status_code: None,
        text: Some(text),
        run: None,
        duration_ms: 0,
    }
}

fn describe_source(source: &DeliverySource) -> String {
    match source {
        DeliverySource::Dataset(dataset) => describe_dataset(dataset),
        DeliverySource::Node(node_id) => {
            format!("节点 {node_id} 的产物（执行时绑定）")
        }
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
        DatasetRef::ImportedFile {
            imported_file_id, ..
        } => format!("导入文件 {imported_file_id}"),
        DatasetRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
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
        ledger_settings::config::save_connection(
            project_dir,
            &Connection {
                connection_id: String::from("conn"),
                label: String::from("fake"),
                kind: ConnectionKind::Sqlite,
                endpoint: String::from("memory"),
                credential_ref: String::new(),
                transport: Default::default(),
            },
        )
        .expect("connections");
        ToolContext::load(
            project_dir,
            &project_dir.join("global"),
            &project_dir.join("models.json"),
            "finalize-test",
            std::sync::Arc::new(ledger_settings::credentials::MemoryStore::default()),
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
                        provenance: Some(serde_json::json!({"sessionId": "finalize-test"})),
                        description: String::new(),
                        description_revision: 0,
                        dag: None,
                        dag_description_revision: None,
                        status: String::from("exploring"),
                        pinned: false,
                        created_at: String::from("2026-12-01T00:00:00Z"),
                    },
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .expect("seed task");
    }

    fn arguments(_task_id: &str, graph: &TaskGraph) -> String {
        json!({ "expectedDescriptionRevision": 0, "dag": graph }).to_string()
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
    fn finalize_schema_exposes_complete_camel_case_dag_contract() {
        let schema = TaskFinalizeTool.schema();
        let parameters = &schema["function"]["parameters"];
        let definitions = parameters["$defs"]
            .as_object()
            .expect("finalizer schema definitions");

        for name in [
            "TaskGraph",
            "GraphNode",
            "GraphEdge",
            "ExtractNodeConfig",
            "TransformNodeConfig",
            "LoadNodeConfig",
            "ConnectorSource",
            "TransformSpec",
            "InputPort",
        ] {
            assert!(definitions.contains_key(name), "missing definition {name}");
        }
        for field in ["fromNode", "toNode"] {
            assert!(definitions["GraphEdge"]["properties"].get(field).is_some());
        }
        let connector = definitions["ConnectorSource"].to_string();
        assert!(connector.contains("\"connectionId\""));
        assert!(connector.contains("\"importedFileId\""));
        assert!(!connector.contains("\"connection_id\""));
        assert!(!connector.contains("\"imported_file_id\""));
        let transform = definitions["TransformSpec"].to_string();
        assert!(transform.contains("\"scriptHash\""));
        assert!(!transform.contains("\"script_hash\""));
        let input = definitions["InputPort"].to_string();
        assert!(input.contains("\"fromNode\""));
        assert!(!input.contains("\"from_node\""));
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

        let loaded = ledger_workspace::dag::load_runnable(project_dir, "task-1")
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
    async fn finalize_accepts_a_graph_without_load() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-no-load");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();
        let mut graph = sample_graph();
        graph.nodes.pop();
        graph.edges.clear();

        let plan = registry
            .plan("task.finalize", &arguments("task-no-load", &graph), &ctx)
            .expect("no-load graph prepares");
        assert!(plan.prepared().summary.contains("无交付节点"));
        let result = plan.execute(&ctx, "call-no-load").await;
        assert_eq!(result.status, ToolStatus::Succeeded);
        assert_eq!(
            ledger_workspace::dag::load_runnable(project_dir, "task-no-load")
                .expect("load")
                .expect("DAG"),
            graph
        );
    }

    #[tokio::test]
    async fn finalize_rejects_session_without_task_and_non_deliver_dataset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        let unlinked = tempfile::tempdir().expect("unlinked temp dir");
        let unlinked_ctx = context(unlinked.path());
        assert!(registry
            .plan(
                "task.finalize",
                &arguments("missing", &sample_graph()),
                &unlinked_ctx,
            )
            .is_err());

        // A non-deliverable direct dataset fails at prepare time (an imported
        // file is not an extraction batch, transform result or backup).
        let mut bad = sample_graph();
        if let GraphNode::Load(c) = &mut bad.nodes[1] {
            c.input = InputPort::Dataset {
                dataset: DatasetRef::ImportedFile {
                    imported_file_id: String::from("import-1"),
                    sha256: String::from("abc"),
                },
            };
            bad.edges.clear();
        }
        assert!(registry
            .plan("task.finalize", &arguments("task-1", &bad), &ctx)
            .is_err());
    }

    #[tokio::test]
    async fn description_update_is_automatic_and_returns_latest_on_conflict() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        let arguments = json!({
            "description": "# Objective\n\nClose two months",
            "expectedDescriptionRevision": 0,
        })
        .to_string();
        let plan = registry
            .plan("task.update_description", &arguments, &ctx)
            .expect("description plan");
        assert!(!plan.approval_required());
        let result = plan.execute(&ctx, "call-description").await;
        assert_eq!(result.status, ToolStatus::Succeeded);
        assert!(result
            .text
            .as_deref()
            .expect("description result")
            .contains("\"descriptionRevision\":1"));

        let stale = registry
            .plan("task.update_description", &arguments, &ctx)
            .expect("stale description plan")
            .execute(&ctx, "call-stale-description")
            .await;
        assert_eq!(stale.status, ToolStatus::Failed);
        assert_eq!(stale.error_code, Some(ErrorCode::WriteConflict));
        let latest = stale.text.expect("latest description returned");
        assert!(latest.contains("Close two months"));
        assert!(latest.contains("\"descriptionRevision\":1"));

        let finalize = registry
            .plan(
                "task.finalize",
                &json!({
                    "expectedDescriptionRevision": 1,
                    "dag": sample_graph(),
                })
                .to_string(),
                &ctx,
            )
            .expect("finalize plan");
        assert!(finalize.approval_required());
    }

    /// extract → transform → load. The transform's product is bound only when
    /// the node runs, so freeze time must accept an unbound upstream input.
    fn transform_graph() -> TaskGraph {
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
                        dataset_ref: Some(sample_dataset()),
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: Vec::new(),
                    transform: TransformSpec::Sql {
                        query: String::from("SELECT 1"),
                    },
                    requires_review: false,
                    reviewable_columns: Vec::new(),
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Load(LoadNodeConfig {
                    id: String::from("load-1"),
                    input: InputPort::Upstream {
                        from_node: String::from("transform-1"),
                    },
                    delivery: sample_plan(),
                }),
            ],
            edges: vec![
                GraphEdge {
                    from_node: String::from("extract-1"),
                    to_node: String::from("transform-1"),
                },
                GraphEdge {
                    from_node: String::from("transform-1"),
                    to_node: String::from("load-1"),
                },
            ],
        }
    }

    #[tokio::test]
    async fn finalize_accepts_unbound_transform_upstream() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();
        let graph = transform_graph();

        let plan = registry
            .plan("task.finalize", &arguments("task-1", &graph), &ctx)
            .expect("prepare accepts a transform upstream");
        assert!(plan.prepared().summary.contains("transform-1"));

        let result = plan.execute(&ctx, "call-finalize").await;
        assert_eq!(result.status, ToolStatus::Succeeded);

        let loaded = ledger_workspace::dag::load_runnable(project_dir, "task-1")
            .expect("load")
            .expect("dag present");
        assert_eq!(loaded, graph);
    }

    /// A frozen prior transform product is deliver-capable on its own.
    #[tokio::test]
    async fn finalize_accepts_frozen_transform_result() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        let mut graph = sample_graph();
        if let GraphNode::Load(c) = &mut graph.nodes[1] {
            c.input = InputPort::Dataset {
                dataset: DatasetRef::TransformResult {
                    transform_id: String::from("t-1"),
                    semantic_hash: String::from("00"),
                },
            };
            graph.edges.clear();
        }

        let plan = registry
            .plan("task.finalize", &arguments("task-1", &graph), &ctx)
            .expect("prepare accepts a transform result");
        let result = plan.execute(&ctx, "call-finalize").await;
        assert_eq!(result.status, ToolStatus::Succeeded);
    }

    /// Guard: a transform construct is still importable for future use.
    #[test]
    fn transform_constructs_compile() {
        let _t = TransformNodeConfig {
            id: "t".into(),
            inputs: Vec::new(),
            transform: TransformSpec::Sql {
                query: "SELECT 1".into(),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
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
        let accepted: Result<FinalizeTaskInput, _> = parse_args(&json!({
            "expectedDescriptionRevision": 0,
            "dag": dag.clone()
        }));
        assert!(accepted.is_ok());
        let rejected: Result<FinalizeTaskInput, _> = parse_args(&json!({
            "expectedDescriptionRevision": 0,
            "graph": dag
        }));
        assert!(rejected.is_err());
    }
}
