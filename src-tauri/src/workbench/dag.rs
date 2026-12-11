use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use ledger_types::{
    ConnectorSource, DatasetRef, GraphNode, InputPort, TaskGraph, TransformScript, TransformSpec,
};
use serde::Serialize;
use tauri::State;

use super::dataset_label;
use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// One node of the task's finalized DAG, flattened for the graph panel.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagNodeDto {
    pub node_id: String,
    /// `extract` | `transform` | `load`.
    pub kind: String,
    /// One-line description: the pulled source, the transform mode, or the
    /// target table.
    pub label: String,
}

/// One dependency edge of the task's DAG.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagEdgeDto {
    pub from_node: String,
    pub to_node: String,
}

/// Full source of one transform node, projected from inline SQL or immutable
/// Script content for the script library and detail view.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagScriptDto {
    pub node_id: String,
    pub name: String,
    pub language: String,
    pub code: String,
    /// Optional display path; content-addressed scripts omit it.
    pub path: Option<String>,
}

/// One dataset declaration associated with a DAG node. `dataset_ref` is absent
/// for an output that has not been materialized yet.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagDatasetDto {
    pub node_id: String,
    pub name: String,
    pub role: String,
    pub dataset_ref: Option<DatasetRef>,
}

/// One external connection associated with an extract or load node.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagConnectionDto {
    pub node_id: String,
    pub role: String,
    pub connection_id: String,
    pub resource: String,
}

/// Resources referenced by the finalized DAG, derived without another store.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagResourcesDto {
    pub datasets: Vec<DagDatasetDto>,
    pub scripts: Vec<DagScriptDto>,
    pub connections: Vec<DagConnectionDto>,
}

/// The task's stored candidate or confirmed DAG in the shape the graph panel renders.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagGraphDto {
    pub dag_hash: String,
    pub nodes: Vec<DagNodeDto>,
    pub edges: Vec<DagEdgeDto>,
    pub resources: DagResourcesDto,
}

impl DagGraphDto {
    fn project(
        graph: &TaskGraph,
        scripts_by_id: &HashMap<String, (TransformScript, String)>,
    ) -> Result<Self, String> {
        let mut datasets = Vec::new();
        let mut scripts = Vec::new();
        let mut connections = Vec::new();

        for node in &graph.nodes {
            match node {
                GraphNode::Extract(config) => {
                    datasets.push(DagDatasetDto {
                        node_id: config.id.clone(),
                        name: config.output.name.clone(),
                        role: String::from("output"),
                        dataset_ref: config.output.dataset_ref.clone(),
                    });
                    let connection = match &config.connector {
                        ConnectorSource::Connector {
                            connection_id,
                            resource,
                        } => Some((connection_id.clone(), resource.clone())),
                        ConnectorSource::Mcp {
                            connection_id,
                            tool,
                            ..
                        } => Some((connection_id.clone(), tool.clone())),
                        ConnectorSource::ImportedFile { .. } => None,
                    };
                    if let Some((connection_id, resource)) = connection {
                        connections.push(DagConnectionDto {
                            node_id: config.id.clone(),
                            role: String::from("source"),
                            connection_id,
                            resource,
                        });
                    }
                }
                GraphNode::Transform(config) => {
                    for input in &config.inputs {
                        datasets.push(DagDatasetDto {
                            node_id: config.id.clone(),
                            name: input
                                .alias
                                .clone()
                                .unwrap_or_else(|| dataset_label(&input.table)),
                            role: String::from("input"),
                            dataset_ref: Some(input.table.clone()),
                        });
                    }
                    datasets.push(DagDatasetDto {
                        node_id: config.id.clone(),
                        name: config.output.name.clone(),
                        role: String::from("output"),
                        dataset_ref: config.output.dataset_ref.clone(),
                    });
                    let TransformSpec::Script { script_id } = &config.transform;
                    let (script, code) = scripts_by_id
                        .get(script_id)
                        .ok_or_else(|| format!("transform script `{script_id}` was not loaded"))?;
                    scripts.push(DagScriptDto {
                        node_id: config.id.clone(),
                        name: script.name.clone(),
                        language: script.language.as_str().to_string(),
                        code: code.clone(),
                        path: None,
                    });
                }
                GraphNode::Load(config) => {
                    if let InputPort::Dataset { dataset } = &config.input {
                        datasets.push(DagDatasetDto {
                            node_id: config.id.clone(),
                            name: dataset_label(dataset),
                            role: String::from("input"),
                            dataset_ref: Some(dataset.clone()),
                        });
                    }
                    connections.push(DagConnectionDto {
                        node_id: config.id.clone(),
                        role: String::from("target"),
                        connection_id: config.delivery.connection_id.clone(),
                        resource: config.delivery.target_table.clone(),
                    });
                }
            }
        }

        Ok(Self {
            dag_hash: ledger_workspace::dag::graph_hash(graph),
            nodes: graph
                .nodes
                .iter()
                .map(|node| match node {
                    GraphNode::Extract(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("extract"),
                        label: match &config.connector {
                            ConnectorSource::Connector {
                                connection_id,
                                resource,
                            } => format!("{connection_id} · {resource}"),
                            ConnectorSource::Mcp {
                                connection_id,
                                tool,
                                ..
                            } => format!("{connection_id} · {tool}"),
                            ConnectorSource::ImportedFile {
                                imported_file_id, ..
                            } => format!("imported · {imported_file_id}"),
                        },
                    },
                    GraphNode::Transform(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("transform"),
                        label: {
                            let TransformSpec::Script { script_id } = &config.transform;
                            let (script, code) = scripts_by_id
                                .get(script_id)
                                .expect("project loads every referenced transform script");
                            format!("{} · {}", script.language.as_str(), first_line(code))
                        },
                    },
                    GraphNode::Load(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("load"),
                        label: config.delivery.target_table.clone(),
                    },
                })
                .collect(),
            edges: graph
                .edges
                .iter()
                .map(|edge| DagEdgeDto {
                    from_node: edge.from_node.clone(),
                    to_node: edge.to_node.clone(),
                })
                .collect(),
            resources: DagResourcesDto {
                datasets,
                scripts,
                connections,
            },
        })
    }
}

async fn load_transform_scripts(
    project_dir: &Path,
    graph: &TaskGraph,
) -> CommandResult<HashMap<String, (TransformScript, String)>> {
    let ids: BTreeSet<&str> = graph
        .nodes
        .iter()
        .filter_map(|node| match node {
            GraphNode::Transform(config) => {
                let TransformSpec::Script { script_id } = &config.transform;
                Some(script_id.as_str())
            }
            _ => None,
        })
        .collect();
    let mut scripts = HashMap::new();
    if ids.is_empty() {
        return Ok(scripts);
    }

    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|error| AppError::internal(format!("open script store: {error}")))?;
    let content = ledger_db::ContentStore::new(project_dir, pool)
        .await
        .map_err(|error| AppError::internal(format!("open script store: {error}")))?;
    for id in ids {
        let script = content
            .get_transform_script(id)
            .await
            .map_err(|error| {
                AppError::internal(format!("resolve transform script `{id}`: {error}"))
            })?
            .ok_or_else(|| AppError::internal(format!("transform script `{id}` not found")))?;
        let code = content.transform_script_source(id).await.map_err(|error| {
            AppError::internal(format!("read transform script `{id}`: {error}"))
        })?;
        scripts.insert(id.to_string(), (script, code));
    }
    Ok(scripts)
}

/// Starts one deliverable task_run for a finalized task and runs its DAG
/// write-back step end-to-end (2026-12-01 spec, `task_run_start`).
///
/// When the approval page already previewed the task there is an
/// `awaiting_confirmation` row carrying the upstream node outputs. We resume
/// that row so the producers do not run a second time — extract is
/// incremental, so a second extraction would hand the second gate a different
/// batch and block the write. Otherwise a fresh run executes the whole graph.
///
/// Returns the task's finalized DAG in the shape the graph panel renders.
///
/// `None` when the task has no finalized graph yet; the panel then shows the
/// empty state instead of calling the run commands.
#[tauri::command]
#[specta::specta]
pub async fn task_get_graph(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<Option<DagGraphDto>> {
    let project_dir = project(&state)?;
    let Some(graph) = ledger_workspace::dag::load_stored(&project_dir, &task_id)? else {
        return Ok(None);
    };
    let scripts = load_transform_scripts(&project_dir, &graph).await?;
    DagGraphDto::project(&graph, &scripts)
        .map(Some)
        .map_err(AppError::internal)
}

/// First line of a multi-line script, shortened for a node label.
fn first_line(text: &str) -> String {
    const LIMIT: usize = 48;
    let line = text.lines().next().unwrap_or_default().trim();
    let mut label: String = line.chars().take(LIMIT).collect();
    if line.chars().count() > LIMIT {
        label.push('…');
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        DeliverPlan, ExtractNodeConfig, GraphEdge, LoadNodeConfig, OutputPort, TransformInput,
        TransformNodeConfig, WriteStrategy,
    };

    #[tokio::test]
    async fn dag_projection_loads_content_addressed_scripts_and_related_resources() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let pool = ledger_db::open(project_dir).await.expect("open database");
        let content = ledger_db::ContentStore::new(project_dir, pool)
            .await
            .expect("content store");
        content
            .put_transform_script(
                "sql-script",
                "SQL transform",
                ledger_types::ScriptLanguage::Sql,
                "SELECT * FROM input",
                "test",
            )
            .await
            .expect("register SQL script");
        let python_script = content
            .put_transform_script(
                "python-script",
                "Python transform",
                ledger_types::ScriptLanguage::Python,
                "print('complete source')",
                "test",
            )
            .await
            .expect("register Python script");
        let input = DatasetRef::ImportedFile {
            imported_file_id: String::from("import-input"),
            sha256: String::from("input-hash"),
        };
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Extract(ExtractNodeConfig {
                    id: String::from("extract"),
                    connector: ConnectorSource::Connector {
                        connection_id: String::from("source-connection"),
                        resource: String::from("public.orders"),
                    },
                    output: OutputPort {
                        name: String::from("orders"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Extract(ExtractNodeConfig {
                    id: String::from("local-extract"),
                    connector: ConnectorSource::ImportedFile {
                        imported_file_id: String::from("import-input"),
                        sha256: String::from("input-hash"),
                    },
                    output: OutputPort {
                        name: String::from("input"),
                        dataset_ref: Some(input.clone()),
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("sql-transform"),
                    inputs: vec![TransformInput {
                        table: input.clone(),
                        alias: Some(String::from("orders")),
                    }],
                    transform: TransformSpec::Script {
                        script_id: String::from("sql-script"),
                    },
                    requires_review: false,
                    reviewable_columns: Vec::new(),
                    output: OutputPort {
                        name: String::from("sql-output"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("python-transform"),
                    inputs: Vec::new(),
                    transform: TransformSpec::Script {
                        script_id: python_script.script_id.clone(),
                    },
                    requires_review: false,
                    reviewable_columns: Vec::new(),
                    output: OutputPort {
                        name: String::from("python-output"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Load(LoadNodeConfig {
                    id: String::from("load"),
                    input: InputPort::Upstream {
                        from_node: String::from("python-transform"),
                    },
                    delivery: DeliverPlan {
                        connection_id: String::from("target-connection"),
                        target_table: String::from("public.result"),
                        strategy: WriteStrategy::InsertListed,
                        match_keys: Vec::new(),
                        column_map: Vec::new(),
                    },
                }),
            ],
            edges: vec![
                GraphEdge {
                    from_node: String::from("local-extract"),
                    to_node: String::from("sql-transform"),
                },
                GraphEdge {
                    from_node: String::from("sql-transform"),
                    to_node: String::from("python-transform"),
                },
                GraphEdge {
                    from_node: String::from("python-transform"),
                    to_node: String::from("load"),
                },
            ],
        };

        let scripts = load_transform_scripts(project_dir, &graph)
            .await
            .expect("load immutable scripts");
        let projection = DagGraphDto::project(&graph, &scripts).expect("DAG projection");

        assert_eq!(projection.resources.scripts.len(), 2);
        assert_eq!(projection.resources.scripts[0].language, "sql");
        assert_eq!(projection.resources.scripts[0].code, "SELECT * FROM input");
        assert_eq!(projection.resources.scripts[1].language, "python");
        assert_eq!(
            projection.resources.scripts[1].code,
            "print('complete source')"
        );
        assert_eq!(projection.resources.scripts[1].path, None);
        assert_eq!(
            projection.nodes[3].label,
            "python · print('complete source')"
        );
        assert!(projection.resources.datasets.iter().any(|dataset| {
            dataset.node_id == "sql-transform"
                && dataset.role == "input"
                && dataset.dataset_ref.as_ref() == Some(&input)
        }));
        assert!(projection.resources.datasets.iter().any(|dataset| {
            dataset.node_id == "python-transform"
                && dataset.role == "output"
                && dataset.dataset_ref.is_none()
        }));
        assert_eq!(projection.resources.connections.len(), 2);
        assert_eq!(
            projection.resources.connections[0].connection_id,
            "source-connection"
        );
        assert_eq!(projection.resources.connections[1].role, "target");
        assert_eq!(
            projection.resources.connections[1].resource,
            "public.result"
        );
    }

    #[test]
    fn dag_projection_rejects_a_python_script_that_was_not_loaded() {
        let script_id = "missing-script";
        let graph = TaskGraph {
            nodes: vec![GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform"),
                inputs: Vec::new(),
                transform: TransformSpec::Script {
                    script_id: script_id.to_string(),
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("output"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };
        let error = DagGraphDto::project(&graph, &HashMap::new())
            .expect_err("missing immutable source must not become an empty script");
        assert!(error.contains(script_id));
    }
}
