use ledger_types::{ConnectorSource, DatasetRef, GraphNode, InputPort, TaskGraph, TransformSpec};
use serde::Serialize;
use tauri::State;

use super::dataset_label;
use crate::error::CommandResult;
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

/// Full source of one transform node, projected for the script library and
/// detail view. This is a read model, not a separately stored script entity.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagScriptDto {
    pub node_id: String,
    pub name: String,
    pub language: String,
    pub code: String,
    /// Workspace-relative path for a file-backed script; inline scripts omit it.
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

/// The task's finalized DAG in the shape the graph panel renders.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagGraphDto {
    pub nodes: Vec<DagNodeDto>,
    pub edges: Vec<DagEdgeDto>,
    pub resources: DagResourcesDto,
}

impl From<&TaskGraph> for DagGraphDto {
    fn from(graph: &TaskGraph) -> Self {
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
                        ConnectorSource::ProjectFile { .. } => None,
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
                    let (language, code, path) = match &config.transform {
                        TransformSpec::Sql { query } => (String::from("sql"), query.clone(), None),
                        TransformSpec::PythonScript { script } => {
                            (String::from("python"), script.clone(), None)
                        }
                        TransformSpec::PythonScriptFile { path, .. } => {
                            (String::from("python"), String::new(), Some(path.clone()))
                        }
                    };
                    scripts.push(DagScriptDto {
                        node_id: config.id.clone(),
                        name: config.id.clone(),
                        language,
                        code,
                        path,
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

        Self {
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
                            ConnectorSource::ProjectFile { path, .. } => path.clone(),
                        },
                    },
                    GraphNode::Transform(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("transform"),
                        label: match &config.transform {
                            TransformSpec::Sql { query } => format!("sql · {}", first_line(query)),
                            TransformSpec::PythonScript { .. } => String::from("python"),
                            TransformSpec::PythonScriptFile { path, .. } => {
                                format!("python · {path}")
                            }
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
        }
    }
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
    Ok(
        ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
            .map(|graph| DagGraphDto::from(&graph)),
    )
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

    #[test]
    fn dag_projection_exposes_full_scripts_and_related_resources() {
        let input = DatasetRef::ProjectFile {
            path: String::from("input.csv"),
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
                    connector: ConnectorSource::ProjectFile {
                        path: String::from("input.csv"),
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
                    transform: TransformSpec::Sql {
                        query: String::from("SELECT * FROM input"),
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
                    transform: TransformSpec::PythonScript {
                        script: String::from("print('complete source')"),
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

        let projection = DagGraphDto::from(&graph);

        assert_eq!(projection.resources.scripts.len(), 2);
        assert_eq!(projection.resources.scripts[0].language, "sql");
        assert_eq!(projection.resources.scripts[0].code, "SELECT * FROM input");
        assert_eq!(projection.resources.scripts[1].language, "python");
        assert_eq!(
            projection.resources.scripts[1].code,
            "print('complete source')"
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
    fn dag_projection_exposes_workspace_script_paths() {
        let graph = TaskGraph {
            nodes: vec![GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform"),
                inputs: Vec::new(),
                transform: TransformSpec::PythonScriptFile {
                    path: String::from("scripts/resolve.py"),
                    sha256: String::from("hash"),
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
        let projection = DagGraphDto::from(&graph);
        assert_eq!(projection.nodes[0].label, "python · scripts/resolve.py");
        assert_eq!(projection.resources.scripts[0].code, "");
        assert_eq!(
            projection.resources.scripts[0].path.as_deref(),
            Some("scripts/resolve.py")
        );
    }
}
