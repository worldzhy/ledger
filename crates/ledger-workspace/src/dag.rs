//! Finalized-DAG persistence and replay (2026-12-01 spec: task state
//! machine + DAG executor, decision D1=C).
//!
//! An exploring-phase agent session produces candidate DAGs. When the user
//! selects exactly one candidate (via the agent calling `task.finalize`),
//! that graph is frozen into the task's own `dag` column and the task
//! transitions `exploring` → `deliverable`. The Tauri-side executor then
//! replays that exact definition for every deliverable task_run.
//!
//! There is no separate transform-DAG table: a task holds exactly one
//! finalized DAG. Candidate DAGs explored in-session stay in memory only.

use std::path::Path;

use ledger_connector_client::ConnectorClient;
use ledger_db::TaskRow;
use ledger_types::{
    ConnectorSource, DatasetRef, DeliverPlan, GraphNode, InputPort, LoadNodeConfig, RowImpact,
    TaskGraph, TransformScript, TransformSpec,
};

use crate::deliver;
use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use ledger_settings::credentials::KeychainStore;

/// Outcome of [`finalize`]: the frozen graph plus the updated task row.
#[derive(Debug, Clone)]
pub struct FinalizedDag {
    pub graph: TaskGraph,
    pub task: TaskRow,
}

/// Stable token for the exact graph a user or agent saw.
pub fn graph_hash(graph: &TaskGraph) -> String {
    let value = serde_json::to_value(graph).expect("task graphs always serialize");
    ledger_db::dag_hash(Some(&value)).expect("a task graph has a hash")
}

/// Loads and verifies the immutable source referenced by a Transform node.
pub fn load_transform_script(
    project_dir: &Path,
    script_id: &str,
) -> Result<(TransformScript, String), WorkspaceError> {
    let project = project_dir.to_path_buf();
    let id = script_id.to_string();
    let (script, source) = ledger_db::run_sync(&project.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&project, pool).await?;
            let script = store
                .get_transform_script(&id)
                .await?
                .ok_or_else(|| ledger_db::DbError::NotFound(format!("transform script `{id}`")))?;
            let source = store.transform_script_source(&script.script_id).await?;
            Ok((script, source))
        })
    })
    .map_err(|error| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("resolve transform script `{script_id}`: {error}"),
        )
    })?;
    let actual_hash = ledger_types::sha256_hex(source.as_bytes());
    if actual_hash != script.script_hash {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform script `{script_id}` hash mismatch: expected `{}`, found `{actual_hash}`",
                script.script_hash
            ),
        ));
    }
    Ok((script, source))
}

/// Validates every script reference before a candidate or its hash is shown to
/// the user. The same check runs again at execution time.
pub fn validate_transform_scripts(
    project_dir: &Path,
    graph: &TaskGraph,
) -> Result<(), WorkspaceError> {
    for node in &graph.nodes {
        if let GraphNode::Transform(config) = node {
            let TransformSpec::Script { script_id } = &config.transform;
            load_transform_script(project_dir, script_id)?;
        }
    }
    Ok(())
}

/// Saves one complete candidate graph without confirming or executing it.
pub fn save_candidate(
    project_dir: &Path,
    task_id: &str,
    graph: &TaskGraph,
    expected_description_revision: i64,
    expected_dag_hash: Option<&str>,
) -> Result<TaskRow, WorkspaceError> {
    validate_transform_scripts(project_dir, graph)?;
    graph
        .validate()
        .map_err(|e| workspace_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;
    validate_load_nodes_for_finalize(graph)?;
    validate_workspace_files_for_finalize(project_dir, graph)?;
    let graph_value = serde_json::to_value(graph)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("encode graph: {e}")))?;
    let task_id_owned = task_id.to_string();
    let expected_dag_hash = expected_dag_hash.map(str::to_string);
    ledger_db::run_sync(project_dir, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            ledger_db::update_task_dag(
                &pool,
                &task_id,
                graph_value,
                expected_description_revision,
                expected_dag_hash.as_deref(),
            )
            .await?;
            ledger_db::get_task(&pool, &task_id)
                .await?
                .ok_or_else(|| ledger_db::DbError::NotFound(format!("task `{task_id}` not found")))
        })
    })
    .map_err(map_finalize_db_error)
}

/// Freezes one exploring-phase candidate graph into the task's `dag` column
/// and transitions the task `exploring` → `deliverable`.
///
/// Validates the graph structure (unique node ids, edges reference real
/// nodes, acyclic, InputPort↔Edge consistency) before persisting. Fails
/// closed when: the task does not exist; the task is not `exploring`; or
/// the graph fails validation.
pub fn finalize(
    project_dir: &Path,
    task_id: &str,
    graph: &TaskGraph,
    expected_description_revision: i64,
) -> Result<FinalizedDag, WorkspaceError> {
    validate_transform_scripts(project_dir, graph)?;
    graph
        .validate()
        .map_err(|e| workspace_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;
    // Freeze-time validation is structural: the graph must have at least one
    // load node, no two loads may write the same target, and every load's
    // input must be resolvable *by shape* — a direct dataset must be
    // deliver-capable now, while an `Upstream` input only needs the upstream
    // node to exist and produce data (its dataset_ref is bound at execution
    // time, so requiring it here would reject every freshly-authored graph).
    validate_load_nodes_for_finalize(graph)?;
    validate_workspace_files_for_finalize(project_dir, graph)?;

    let task_id_owned = task_id.to_string();
    let project_dir_owned = project_dir.to_path_buf();
    let graph_value = serde_json::to_value(graph)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("encode graph: {e}")))?;
    let graph_clone = graph.clone();

    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        let graph_value = graph_value.clone();
        Box::pin(async move {
            let task = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("task `{task_id}` not found"))
                })?;
            if task.status != "exploring" {
                return Err(ledger_db::DbError::Other(format!(
                    "task `{task_id}` is in status `{}`, not exploring; re-finalizing is not allowed",
                    task.status
                )));
            }
            if task.description_revision != expected_description_revision {
                return Err(ledger_db::DbError::Conflict(format!(
                    "task `{task_id}` is now at description revision {}; reload before finalizing revision {expected_description_revision}",
                    task.description_revision
                )));
            }
            ledger_db::finalize_task(&pool, &task_id, graph_value, expected_description_revision).await?;
            let task = ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .expect("task row re-read after finalize");
            Ok(FinalizedDag { graph: graph_clone, task })
        })
    })
    .map_err(map_finalize_db_error)
}

fn map_finalize_db_error(e: ledger_db::DbError) -> WorkspaceError {
    match e {
        ledger_db::DbError::Conflict(message) => workspace_error(ErrorCode::WriteConflict, message),
        ledger_db::DbError::NotFound(message) => {
            workspace_error(ErrorCode::ResourceNotFound, message)
        }
        ledger_db::DbError::Other(message) if message.starts_with("task `") => {
            workspace_error(ErrorCode::InvalidRequest, message)
        }
        other => workspace_error(ErrorCode::Internal, format!("ledger.db: {other}")),
    }
}

/// Only a dataset that names a concrete produced table can be a deliver input:
/// an extraction batch, a transform result (ADR-038), or a backup.
fn validate_delivery_dataset(dataset: &DatasetRef) -> Result<(), WorkspaceError> {
    match dataset {
        DatasetRef::ExtractionBatch { .. }
        | DatasetRef::TransformResult { .. }
        | DatasetRef::Backup { .. } => Ok(()),
        _ => Err(workspace_error(
            ErrorCode::InvalidRequest,
            "only an extraction batch, a transform result or a backup can be the deliver dataset"
                .to_string(),
        )),
    }
}

/// Verifies imported-file Extract sources and direct Transform inputs at freeze
/// time. Execution repeats the same hash checks so edits cannot change meaning.
fn validate_workspace_files_for_finalize(
    project_dir: &Path,
    graph: &TaskGraph,
) -> Result<(), WorkspaceError> {
    for node in &graph.nodes {
        match node {
            GraphNode::Extract(config) => {
                if let ConnectorSource::ImportedFile {
                    imported_file_id,
                    sha256,
                } = &config.connector
                {
                    let expected = DatasetRef::ImportedFile {
                        imported_file_id: imported_file_id.clone(),
                        sha256: sha256.clone(),
                    };
                    ledger_parquet_catalog::resolve_dataset_ref(project_dir, &expected)?;
                    if config
                        .output
                        .dataset_ref
                        .as_ref()
                        .is_some_and(|dataset| dataset != &expected)
                    {
                        return Err(workspace_error(
                            ErrorCode::InvalidRequest,
                            format!(
                                "extract node `{}` output does not match its imported file source",
                                config.id
                            ),
                        ));
                    }
                }
            }
            GraphNode::Transform(config) => {
                for input in &config.inputs {
                    match &input.table {
                        DatasetRef::ImportedFile { .. } => {
                            ledger_parquet_catalog::resolve_dataset_ref(project_dir, &input.table)?;
                        }
                        DatasetRef::ProjectFile { .. } => {
                            return Err(workspace_error(
                                ErrorCode::InvalidRequest,
                                "workspace files must enter a DAG through an imported-file Extract node",
                            ));
                        }
                        _ => {}
                    }
                }
            }
            GraphNode::Load(_) => {}
        }
    }
    Ok(())
}

/// Freeze-time structural check for the load nodes.
///
/// The agent-facing `task.finalize` tool calls this too, so freeze-time
/// acceptance has exactly one definition.
///
/// Two sinks may not write the same `(connection_id, target_table)`: their
/// plans would describe the same rows, so the second write would silently undo
/// the first and no reconciliation could attribute the result. This mirrors
/// dbt's duplicate-relation check.
///
/// Unlike [`load_node_delivery`], this never requires an upstream node's
/// `dataset_ref` to be bound — that happens during execution. It only checks
/// that the input is well formed: an `Upstream` input must point at an
/// extract/transform node, a `Dataset` input must already be deliver-capable.
pub fn validate_load_nodes_for_finalize(graph: &TaskGraph) -> Result<(), WorkspaceError> {
    let loads: Vec<&LoadNodeConfig> = graph
        .nodes
        .iter()
        .filter_map(|n| match n {
            GraphNode::Load(c) => Some(c),
            _ => None,
        })
        .collect();
    let mut targets: Vec<(&str, &str, &str)> = Vec::new();
    for load in &loads {
        let target = (
            load.delivery.connection_id.as_str(),
            load.delivery.target_table.as_str(),
            load.id.as_str(),
        );
        if let Some((_, _, previous)) = targets
            .iter()
            .find(|(connection_id, table, _)| *connection_id == target.0 && *table == target.1)
        {
            return Err(workspace_error(
                ErrorCode::InvalidRequest,
                format!(
                    "load nodes `{previous}` and `{}` both write to {}.{}; one target can only be written once per run",
                    load.id, target.0, target.1
                ),
            ));
        }
        targets.push(target);
        validate_load_input_for_finalize(graph, load)?;
    }
    Ok(())
}

/// Freeze-time shape check for one load node's input port.
fn validate_load_input_for_finalize(
    graph: &TaskGraph,
    load: &LoadNodeConfig,
) -> Result<(), WorkspaceError> {
    match &load.input {
        InputPort::Dataset { dataset } => validate_delivery_dataset(dataset),
        InputPort::Upstream { from_node } => {
            match graph.nodes.iter().find(|n| n.node_id() == from_node) {
                Some(GraphNode::Extract(_)) | Some(GraphNode::Transform(_)) => Ok(()),
                Some(GraphNode::Load(_)) => Err(workspace_error(
                    ErrorCode::InvalidRequest,
                    format!("load node cannot consume another load node `{from_node}`"),
                )),
                None => Err(workspace_error(
                    ErrorCode::InvalidRequest,
                    format!("load node's Upstream input references unknown node `{from_node}`"),
                )),
            }
        }
    }
}

/// Loads the stored DAG for display or for an already-started stepwise run.
/// This does not assert that the current description has been reconfirmed.
pub fn load_stored(project_dir: &Path, task_id: &str) -> Result<Option<TaskGraph>, WorkspaceError> {
    let Some(task) = load_task(project_dir, task_id)? else {
        return Ok(None);
    };
    decode_stored(task)
}

/// Loads a DAG only when the task is deliverable and its current description
/// is the exact revision confirmed with that DAG.
pub fn load_runnable(
    project_dir: &Path,
    task_id: &str,
) -> Result<Option<TaskGraph>, WorkspaceError> {
    let Some(task) = load_task(project_dir, task_id)? else {
        return Ok(None);
    };
    if task.status != "deliverable"
        || task.dag_description_revision != Some(task.description_revision)
    {
        return Ok(None);
    }
    decode_stored(task)
}

fn load_task(project_dir: &Path, task_id: &str) -> Result<Option<TaskRow>, WorkspaceError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_id_owned = task_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_task(&pool, &task_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

fn decode_stored(task: TaskRow) -> Result<Option<TaskGraph>, WorkspaceError> {
    let Some(dag_value) = task.dag else {
        return Ok(None);
    };
    let graph: TaskGraph = serde_json::from_value(dag_value).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("decode task.dag for task `{}`: {e}", task.task_id),
        )
    })?;
    Ok(Some(graph))
}

/// Extracts the single load node's delivery plan and input dataset from a
/// finalized graph.
///
/// The current executor only supports one load node; multi-load graphs are
/// out of scope for batch-2. Fails when the graph has zero or more than one
/// load node. The dataset is resolved from the load node's InputPort:
/// `Dataset { dataset }` → the given dataset; `Upstream { from_node }` → the
/// upstream node's output port.
pub fn load_node_delivery(graph: &TaskGraph) -> Result<(&DeliverPlan, DatasetRef), WorkspaceError> {
    let mut loads = graph.nodes.iter().filter_map(|n| match n {
        GraphNode::Load(c) => Some(c),
        _ => None,
    });
    let load = loads.next().ok_or_else(|| {
        workspace_error(
            ErrorCode::InvalidRequest,
            "graph has no load node".to_string(),
        )
    })?;
    if loads.next().is_some() {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            "graph has more than one load node; multi-load graphs are not supported yet"
                .to_string(),
        ));
    }
    let dataset = resolve_load_input_dataset(load, graph)?;
    Ok((&load.delivery, dataset))
}

/// Resolves a load node's input dataset from its InputPort.
fn resolve_load_input_dataset(
    load: &LoadNodeConfig,
    graph: &TaskGraph,
) -> Result<DatasetRef, WorkspaceError> {
    match &load.input {
        InputPort::Dataset { dataset } => Ok(dataset.clone()),
        InputPort::Upstream { from_node } => {
            let upstream = graph
                .nodes
                .iter()
                .find(|n| n.node_id() == from_node)
                .ok_or_else(|| {
                    workspace_error(
                        ErrorCode::Internal,
                        format!("load node's Upstream input references unknown node `{from_node}`"),
                    )
                })?;
            let dataset_ref = match upstream {
                GraphNode::Extract(c) => c.output.dataset_ref.clone(),
                GraphNode::Transform(c) => c.output.dataset_ref.clone(),
                GraphNode::Load(_) => None,
            };
            dataset_ref.ok_or_else(|| {
                workspace_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "load node's Upstream input `{from_node}` has no bound dataset_ref yet"
                    ),
                )
            })
        }
    }
}

/// Builds the [`deliver::DeliverContext`] the data-plane passes need, from a
/// finalized DAG. `plan_override` lets the approval card's edited plan ride
/// the replay instead of the frozen one.
fn deliver_context<'a>(
    resolved: &'a ledger_types::Connection,
    auth: &'a str,
    rows_dir: &'a std::path::Path,
    project_dir: &'a std::path::Path,
    plan: &'a DeliverPlan,
) -> deliver::DeliverContext<'a> {
    deliver::DeliverContext {
        connection: resolved,
        auth,
        plan,
        rows_dir,
        project_dir,
    }
}

/// Runs one dry-run pass over the finalized DAG's delivery step. Returns
/// the measured row impact without writing anything.
///
/// `rows_dir` is the already-resolved parquet path this pass reads from, so
/// the caller decides where the rows come from — a committed extraction
/// batch, a backup snapshot, or an intermediate transform output.
pub async fn preview_write_back(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    plan: &DeliverPlan,
    rows_dir: &Path,
) -> Result<RowImpact, WorkspaceError> {
    let connections = ledger_settings::config::load_connections(project_dir)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("load connections: {e}")))?;
    let resolved = ledger_connector_client::access::resolve(
        project_dir,
        &plan.connection_id,
        &connections.connections,
        client,
        &KeychainStore::new(),
    )?;
    let context = deliver_context(
        &resolved.connection,
        &resolved.auth,
        rows_dir,
        project_dir,
        plan,
    );
    deliver::dry_run(
        client,
        &context,
        &deliver::DryRunOptions {
            should_backup: true,
        },
    )
    .await
}

/// Runs the finalized DAG's delivery step for real: second gate (rerun
/// dry-run vs the approved row impact) → execute → post-execution
/// reconciliation → sink row mirror.
///
/// `approved_row_impact` is the server-measured impact approved for this sink;
/// `task_run_id` + `node_id` identify the `task_run_deliverable` row this pass
/// stamps. Returns the written row count
/// and the execution-time rerun measurement; a drift blocks before writing and
/// reports [`deliver::SecondGateOutcome::Blocked`] instead.
#[allow(clippy::too_many_arguments)]
pub async fn execute_write_back(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    plan: &DeliverPlan,
    rows_dir: &Path,
    approved_row_impact: &RowImpact,
    task_run_id: &str,
    node_id: &str,
) -> Result<deliver::SecondGateOutcome, WorkspaceError> {
    let connections = ledger_settings::config::load_connections(project_dir)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("load connections: {e}")))?;
    let resolved = ledger_connector_client::access::resolve(
        project_dir,
        &plan.connection_id,
        &connections.connections,
        client,
        &KeychainStore::new(),
    )?;
    let context = deliver_context(
        &resolved.connection,
        &resolved.auth,
        rows_dir,
        project_dir,
        plan,
    );
    let outcome = deliver::execute_with_second_gate(
        client,
        &context,
        &deliver::DryRunOptions {
            should_backup: true,
        },
        approved_row_impact,
    )
    .await?;
    if let deliver::SecondGateOutcome::Executed {
        written_rows,
        ref rerun_row_impact,
    } = outcome
    {
        deliver::finalize_execute(
            client,
            &context,
            task_run_id,
            node_id,
            written_rows,
            approved_row_impact,
            rerun_row_impact.clone(),
            project_dir,
        )
        .await?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_parquet_catalog as catalog;
    use ledger_types::{
        ConnectorSource, DeliverColumnMap, GraphEdge, OutputPort, TransformInput,
        TransformNodeConfig, TransformSpec, WriteStrategy,
    };

    /// Seeds an exploring-phase task row directly in ledger.db, bypassing the
    /// old `workbench::tasks` layer that used to wrap it.
    fn seed_task(project_dir: &Path, task_id: &str) {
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
                        provenance: None,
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

    fn seed_import(project_dir: &Path, bytes: &[u8]) -> ledger_types::ImportedFile {
        let source = project_dir.join("input.csv");
        std::fs::write(&source, bytes).expect("input");
        crate::store::import_file(project_dir, &source).expect("import")
    }

    fn seed_script(
        project_dir: &Path,
        script_id: &str,
        language: ledger_types::ScriptLanguage,
        source: &str,
    ) -> String {
        let project = project_dir.to_path_buf();
        let id = script_id.to_string();
        let source = source.to_string();
        ledger_db::run_sync(&project.clone(), move |pool| {
            Box::pin(async move {
                let store = ledger_db::ContentStore::new(&project, pool).await?;
                store
                    .put_transform_script(&id, "test-transform", language, &source, "test")
                    .await
                    .map(|script| script.script_id)
            })
        })
        .expect("seed named transform script")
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

    /// Two-node graph: extract → load (batch-2 minimum executor shape).
    fn sample_graph() -> TaskGraph {
        let dataset = sample_dataset();
        let plan = sample_plan();
        TaskGraph {
            nodes: vec![
                GraphNode::Extract(ledger_types::ExtractNodeConfig {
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
    fn finalize_moves_exploring_task_to_deliverable_and_stores_dag() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");

        let finalized = finalize(project_dir, "task-1", &sample_graph(), 0).expect("finalize");
        assert_eq!(finalized.task.status, "deliverable");
        assert_eq!(finalized.graph, sample_graph());

        let loaded = load_runnable(project_dir, "task-1")
            .expect("load")
            .expect("dag present");
        assert_eq!(loaded, sample_graph());
    }

    #[test]
    fn finalize_maps_database_conflicts_to_write_conflicts() {
        let error = map_finalize_db_error(ledger_db::DbError::Conflict(String::from(
            "task `task-1` changed during finalize",
        )));
        assert_eq!(error.error_code(), ErrorCode::WriteConflict);
    }

    #[test]
    fn finalize_rejects_non_exploring_tasks_and_invalid_datasets() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-1");

        // First finalize succeeds.
        finalize(project_dir, "task-1", &sample_graph(), 0).expect("first finalize");
        // Second finalize on the now-deliverable task is rejected.
        assert!(finalize(project_dir, "task-1", &sample_graph(), 0).is_err());

        // A graph whose load node directly references a non-deliver dataset
        // cannot be finalized.
        seed_task(project_dir, "task-2");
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
        assert!(finalize(project_dir, "task-2", &bad, 0).is_err());

        // Unknown task id.
        assert!(finalize(project_dir, "missing", &sample_graph(), 0).is_err());
    }

    #[test]
    fn finalize_accepts_extract_transform_and_load_only_graphs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        let imported = seed_import(project_dir, b"id\n1\n");
        let dataset = DatasetRef::ImportedFile {
            imported_file_id: imported.imported_file_id.clone(),
            sha256: imported.content_hash.clone(),
        };
        let extract = GraphNode::Extract(ledger_types::ExtractNodeConfig {
            id: String::from("extract-1"),
            connector: ConnectorSource::ImportedFile {
                imported_file_id: imported.imported_file_id.clone(),
                sha256: imported.content_hash.clone(),
            },
            output: OutputPort {
                name: String::from("input"),
                dataset_ref: Some(dataset.clone()),
            },
        });

        seed_task(project_dir, "extract-only");
        finalize(
            project_dir,
            "extract-only",
            &TaskGraph {
                nodes: vec![extract],
                edges: Vec::new(),
            },
            0,
        )
        .expect("extract-only graph finalizes");

        seed_script(
            project_dir,
            "fixed",
            ledger_types::ScriptLanguage::Python,
            "print('ok')",
        );
        seed_task(project_dir, "transform-only");
        finalize(
            project_dir,
            "transform-only",
            &TaskGraph {
                nodes: vec![GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![TransformInput {
                        table: dataset.clone(),
                        alias: Some(String::from("input")),
                    }],
                    transform: TransformSpec::Script {
                        script_id: String::from("fixed"),
                    },
                    requires_review: true,
                    reviewable_columns: Vec::new(),
                    output: OutputPort {
                        name: String::from("output"),
                        dataset_ref: None,
                    },
                })],
                edges: Vec::new(),
            },
            0,
        )
        .expect("transform-only graph finalizes");

        // The single-node restore test below covers the load-only shape.
    }

    #[test]
    fn finalize_rejects_an_extract_output_that_does_not_match_its_import() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        let imported = seed_import(project_dir, b"id\n1\n");
        seed_task(project_dir, "mismatched-output");
        let graph = TaskGraph {
            nodes: vec![GraphNode::Extract(ledger_types::ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::ImportedFile {
                    imported_file_id: imported.imported_file_id,
                    sha256: imported.content_hash,
                },
                output: OutputPort {
                    name: String::from("input"),
                    dataset_ref: Some(DatasetRef::ImportedFile {
                        imported_file_id: String::from("another-import"),
                        sha256: "a".repeat(64),
                    }),
                },
            })],
            edges: Vec::new(),
        };
        let error = finalize(project_dir, "mismatched-output", &graph, 0)
            .expect_err("mismatched output is rejected");
        assert!(error.to_string().contains("does not match"));
    }

    #[test]
    fn finalize_rejects_imported_file_drift() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        let imported = seed_import(project_dir, b"original");
        std::fs::write(
            project_dir
                .join(".ledger/imports")
                .join(&imported.content_hash)
                .join("input.csv"),
            "changed",
        )
        .expect("tamper import");
        seed_task(project_dir, "drifted");
        let graph = TaskGraph {
            nodes: vec![GraphNode::Extract(ledger_types::ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::ImportedFile {
                    imported_file_id: imported.imported_file_id,
                    sha256: imported.content_hash,
                },
                output: OutputPort {
                    name: String::from("input"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };
        let error = finalize(project_dir, "drifted", &graph, 0).expect_err("drift is rejected");
        assert!(error.to_string().contains("hash mismatch"));
    }

    /// Regression: a freshly-authored extract → transform → load graph has no
    /// bound `dataset_ref` anywhere (they are bound at execution time), so
    /// finalize must validate structure only.
    #[test]
    fn finalize_accepts_upstream_load_input_without_bound_dataset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-upstream-1");
        seed_script(
            project_dir,
            "upstream-transform",
            ledger_types::ScriptLanguage::Sql,
            "COPY (SELECT * FROM read_parquet('in.parquet')) TO 'out.parquet' (FORMAT PARQUET)",
        );

        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Extract(ledger_types::ExtractNodeConfig {
                    id: String::from("extract-1"),
                    connector: ConnectorSource::Connector {
                        connection_id: String::from("conn"),
                        resource: String::from("public.customers"),
                    },
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: Vec::new(),
                    transform: TransformSpec::Script {
                        script_id: String::from("upstream-transform"),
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
        };

        let finalized = finalize(project_dir, "task-upstream-1", &graph, 0)
            .expect("unbound upstream graph must finalize");
        assert_eq!(finalized.task.status, "deliverable");
    }

    /// Restore template scenario: a single load node whose InputPort is a
    /// backup dataset — must finalize cleanly. Mirrors what
    /// `restore_create_task` builds in the Tauri layer.
    #[test]
    fn finalize_accepts_backup_dataset_for_restore() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "restore-task-1");

        let restore_graph = TaskGraph {
            nodes: vec![GraphNode::Load(LoadNodeConfig {
                id: String::from("load-1"),
                input: InputPort::Dataset {
                    dataset: DatasetRef::Backup {
                        backup_id: String::from("bak-abc123"),
                        sha256: String::from(
                            "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
                        ),
                    },
                },
                delivery: DeliverPlan {
                    connection_id: String::from("conn-target"),
                    target_table: String::from("public.customers"),
                    strategy: WriteStrategy::UpsertAndDeleteNotListed,
                    match_keys: Vec::new(),
                    column_map: Vec::new(),
                },
            })],
            edges: vec![],
        };

        let finalized = finalize(project_dir, "restore-task-1", &restore_graph, 0)
            .expect("finalize restore graph");
        assert_eq!(finalized.task.status, "deliverable");

        let loaded = load_runnable(project_dir, "restore-task-1")
            .expect("load")
            .expect("graph present");
        let (plan, dataset) = load_node_delivery(&loaded).expect("load node");
        match &dataset {
            DatasetRef::Backup { backup_id, sha256 } => {
                assert_eq!(backup_id, "bak-abc123");
                assert!(sha256.starts_with("deadbeef"));
            }
            other => panic!("expected Backup dataset, got {other:?}"),
        }
        assert_eq!(plan.strategy, WriteStrategy::UpsertAndDeleteNotListed);
        assert_eq!(plan.target_table, "public.customers");
    }

    /// Two sinks writing the same `(connection, table)` would silently overwrite
    /// each other, so finalize refuses the graph (dbt's duplicate relation).
    #[test]
    fn finalize_rejects_two_loads_writing_the_same_target() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-dup-1");

        let mut graph = sample_graph();
        let duplicate = match graph.nodes.get(1) {
            Some(GraphNode::Load(config)) => {
                let mut cloned = config.clone();
                cloned.id = String::from("load-2");
                cloned
            }
            _ => panic!("sample graph ends in a load node"),
        };
        graph.nodes.push(GraphNode::Load(duplicate));
        graph.edges.push(GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("load-2"),
        });

        let error = finalize(project_dir, "task-dup-1", &graph, 0).expect_err("duplicate target");
        assert!(
            error.to_string().contains("both write to"),
            "unexpected error: {error}"
        );
        // The task must stay explorable after a rejected finalize.
        let loaded = load_runnable(project_dir, "task-dup-1").expect("load");
        assert!(
            loaded.is_none(),
            "a rejected finalize must not freeze a DAG"
        );
    }

    /// A multi-sink graph finalizes: each load node is an independent sink with
    /// its own plan, as long as the targets differ.
    #[test]
    fn finalize_accepts_a_multi_sink_graph() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task(project_dir, "task-multi-1");

        let mut graph = sample_graph();
        let mut second = match graph.nodes.get(1) {
            Some(GraphNode::Load(config)) => config.clone(),
            _ => panic!("sample graph ends in a load node"),
        };
        second.id = String::from("load-2");
        second.delivery.target_table = String::from("public.orders");
        graph.nodes.push(GraphNode::Load(second));
        graph.edges.push(GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("load-2"),
        });

        let finalized = finalize(project_dir, "task-multi-1", &graph, 0)
            .expect("two sinks with different targets must finalize");
        assert_eq!(finalized.task.status, "deliverable");
        let loads = load_runnable(project_dir, "task-multi-1")
            .expect("load")
            .expect("dag present")
            .nodes
            .into_iter()
            .filter(|node| matches!(node, GraphNode::Load(_)))
            .count();
        assert_eq!(loads, 2);
    }

    /// End-to-end smoke: task.finalize (exploring → deliverable + DAG row)    /// → DAG executor preview + execute → task_run row persisted.
    ///
    /// Uses a sqlite connection (no credential needed) and a stub connector
    /// client so the run stays in-process.
    #[tokio::test]
    async fn e2e_finalize_then_executor_persists_task_run() {
        use ledger_connector_client::{ConnectorClientError, HostHealth};
        use ledger_connector_protocol::{
            CallToolRequest, CallToolResponse, DeliverMode, DeliverRequest, DeliverResponse,
            ExtractRequest, ExtractResponse, QueryRequest, QueryResponse,
        };
        use ledger_types::{Catalog, Connection, ConnectionKind};

        /// Stub connector client: dry-run returns N=42 inserted; execute
        /// returns N=42 written; query reconciliation returns 42 rows.
        struct SmokeClient;
        #[async_trait::async_trait]
        impl ConnectorClient for SmokeClient {
            fn health(&self) -> HostHealth {
                HostHealth {
                    protocol_version: 1,
                    connection_kinds: vec![ledger_types::ConnectionKind::Sqlite],
                }
            }
            async fn discover(
                &self,
                _: &Connection,
                _: &str,
            ) -> Result<Catalog, ConnectorClientError> {
                Err(ConnectorClientError::Coded {
                    code: ledger_error_codes::ErrorCode::Internal,
                    message: String::from("stub"),
                })
            }
            async fn extract(
                &self,
                _: &ExtractRequest,
            ) -> Result<ExtractResponse, ConnectorClientError> {
                Err(ConnectorClientError::Coded {
                    code: ledger_error_codes::ErrorCode::Internal,
                    message: String::from("stub"),
                })
            }
            async fn query(&self, _: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
                Ok(QueryResponse::Preview {
                    columns: vec![],
                    row_count: 42,
                    bytes: 0,
                    truncated: false,
                    sha256: String::new(),
                })
            }
            async fn call_tool(
                &self,
                _: &CallToolRequest,
            ) -> Result<CallToolResponse, ConnectorClientError> {
                Err(ConnectorClientError::Coded {
                    code: ledger_error_codes::ErrorCode::Internal,
                    message: String::from("stub"),
                })
            }
            async fn deliver(
                &self,
                request: &DeliverRequest,
            ) -> Result<DeliverResponse, ConnectorClientError> {
                Ok(match request.mode {
                    DeliverMode::DryRun => DeliverResponse {
                        mode: DeliverMode::DryRun,
                        affected_rows: 42,
                        written_rows: 0,
                        inserted_rows: Some(42),
                        updated_rows: Some(0),
                        deleted_rows: Some(0),
                        backup_id: None,
                    },
                    DeliverMode::Execute => DeliverResponse {
                        mode: DeliverMode::Execute,
                        affected_rows: 42,
                        written_rows: 42,
                        inserted_rows: Some(42),
                        updated_rows: Some(0),
                        deleted_rows: Some(0),
                        backup_id: None,
                    },
                })
            }
        }

        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();

        // 1. Configure a sqlite connection (no credential).
        ledger_settings::config::save_connection(
            project_dir,
            &Connection {
                connection_id: String::from("conn"),
                label: String::from("sqlite"),
                kind: ConnectionKind::Sqlite,
                endpoint: String::from(":memory:"),
                credential_ref: String::new(),
                transport: Default::default(),
            },
        )
        .expect("connections");

        // 2. Seed a committed extraction batch: parquet blob + ledger.db row.
        let parquet_bytes = b"placeholder parquet";
        let pool = ledger_db::open(project_dir).await.expect("open ledger.db");

        // save_connection already created the parent row required by extraction.

        let store = ledger_db::ParquetStore::new(project_dir, pool.clone())
            .await
            .expect("parquet store");
        let file_hash = store
            .put(parquet_bytes, Some(1))
            .await
            .expect("put parquet blob");
        let extraction = ledger_db::ExtractionRow {
            extraction_id: String::from("batch-1"),
            connection_id: String::from("conn"),
            resource: String::from("public.customers"),
            write_mode: String::from("full"),
            status: String::from("committed"),
            primary_key: None,
            schema: serde_json::json!({}),
            row_count: 1,
            bytes: parquet_bytes.len() as i64,
            file_hash: Some(file_hash.clone()),
            rows_hash: Some(file_hash.clone()),
            files: None,
            watermark_before: None,
            watermark_after: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            task_run_id: None,
            started_at: String::from("2026-12-01T00:00:00Z"),
            finished_at: String::from("2026-12-01T00:01:00Z"),
        };
        ledger_db::insert_extraction(&pool, &extraction)
            .await
            .expect("seed extraction row");

        // 3. Seed an exploring task.
        seed_task(project_dir, "task-1");

        // 4. task.finalize: exploring → deliverable + DAG row persisted.
        let finalized = finalize(project_dir, "task-1", &sample_graph(), 0).expect("finalize");
        assert_eq!(finalized.task.status, "deliverable");
        assert!(load_runnable(project_dir, "task-1")
            .expect("load")
            .is_some());

        // 5. Resolve plan + dataset from the finalized graph.
        let client = SmokeClient;
        let graph = sample_graph();
        let (plan, dataset) = load_node_delivery(&graph).expect("load node");

        // 6. Preview: dry-run over the resolved delivery.
        let rows_dir = catalog::resolve_dataset_ref(project_dir, &dataset).expect("rows dir");
        let impact = preview_write_back(&client, project_dir, plan, &rows_dir)
            .await
            .expect("preview");
        assert_eq!(impact.inserted_rows, Some(42));

        // 7. Execute: second gate → write → reconcile → task_run row.
        let task_run_id = String::from("run-smoke-1");
        let plan_json = serde_json::to_value(plan).expect("plan json");
        let source_json = serde_json::to_value(&dataset).expect("source json");

        // Mimic task_run_start's insert.
        let row = ledger_db::TaskRunRow {
            task_run_id: task_run_id.clone(),
            task_id: Some(String::from("task-1")),
            phase: ledger_db::TaskRunPhase::Deliverable,
            status: ledger_db::TaskRunStatus::Running,
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: String::from("2026-12-01T00:00:00Z"),
            finished_at: None,
            error_code: None,
            plan: Some(plan_json.clone()),
            approved_row_impact: None,
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            dag_state: None,
            source_ref: Some(source_json),
        };
        ledger_db::insert_task_run(&pool, &row)
            .await
            .expect("insert task_run");
        // Every sink has its own deliverable row; approval happens per sink.
        ledger_db::record_deliverable(
            &pool,
            &task_run_id,
            "load-1",
            &plan_json,
            Some("tmp/load-1.parquet"),
            Some(&serde_json::to_value(&impact).expect("impact json")),
            ledger_db::DELIVERABLE_AWAITING,
            None,
            "2026-12-01T00:00:00Z",
            None,
        )
        .await
        .expect("record sink");
        assert!(
            ledger_db::approve_deliverable(&pool, &task_run_id, "load-1")
                .await
                .expect("approve sink")
        );

        // Now drive the executor.
        let outcome = execute_write_back(
            &SmokeClient,
            project_dir,
            plan,
            &rows_dir,
            &impact,
            &task_run_id,
            "load-1",
        )
        .await
        .expect("execute");
        match outcome {
            deliver::SecondGateOutcome::Executed { written_rows, .. } => {
                assert_eq!(written_rows, 42);
            }
            deliver::SecondGateOutcome::Blocked { .. } => panic!("smoke: second gate blocked"),
        }

        // Re-read the sink: finalize_execute should have stamped it.
        let sink = ledger_db::get_deliverable(&pool, &task_run_id, "load-1")
            .await
            .expect("get sink")
            .expect("sink row present");
        assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED);
        assert_eq!(sink.written_rows, Some(42));
        assert!(sink.finished_at.is_some(), "finished_at stamped");
    }
}
