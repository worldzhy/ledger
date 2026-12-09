use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ledger_error_codes::ErrorCode;
use ledger_types::{DagState, DatasetRef, InputPort, NodeOutput};

use crate::error::{workspace_error, WorkspaceError};
use crate::transform::reviewed_subset;
use ledger_parquet_catalog as catalog;

/// The executor's view of a node's runtime artifacts: the dataset it produced
/// and the verified parquet path the catalog resolved for it.
pub(super) struct NodeRuntime {
    pub(super) dataset: DatasetRef,
    pub(super) output_path: PathBuf,
}

/// Records a node's produced dataset on the state, so a later resume can
/// rebuild the runtime registry by resolving the dataset reference through the
/// catalog (ADR-038 decision one: nodes pass datasets, not paths).
pub(super) fn record_output(
    node_id: &str,
    registry: &HashMap<String, NodeRuntime>,
    state: &mut DagState,
) {
    let Some(runtime) = registry.get(node_id) else {
        return;
    };
    state
        .node_outputs
        .retain(|output| output.node_id != node_id);
    state.node_outputs.push(NodeOutput {
        node_id: node_id.to_string(),
        dataset: runtime.dataset.clone(),
    });
}

/// Rebuilds the runtime registry from a resumed run's recorded node datasets.
///
/// Without this, a resumed run would see its skipped upstream nodes as
/// "not yet executed" and fail to resolve their downstream inputs.
pub(super) fn seed_registry_from_state(
    project_dir: &Path,
    state: &DagState,
) -> HashMap<String, NodeRuntime> {
    let mut registry = HashMap::new();
    for output in &state.node_outputs {
        if let Ok(output_path) = catalog::resolve_dataset_ref(project_dir, &output.dataset) {
            registry.insert(
                output.node_id.clone(),
                NodeRuntime {
                    dataset: output.dataset.clone(),
                    output_path,
                },
            );
        }
    }
    registry
}

/// Resolve a non-extract node's input dataset plus its verified parquet path.
///
/// * [`InputPort::Upstream`] — looks up `from_node` in the runtime registry
///   (populated by already-executed nodes).
/// * [`InputPort::Dataset`] — delegates to
///   [`catalog::resolve_dataset_ref`].
pub(super) fn resolve_input_dataset(
    project_dir: &Path,
    input: &InputPort,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<(DatasetRef, PathBuf), WorkspaceError> {
    match input {
        InputPort::Upstream { from_node } => {
            let runtime = registry.get(from_node).ok_or_else(|| {
                workspace_error(
                    ErrorCode::Internal,
                    format!("upstream node `{from_node}` not yet executed"),
                )
            })?;
            Ok((runtime.dataset.clone(), runtime.output_path.clone()))
        }
        InputPort::Dataset { dataset } => {
            let path = catalog::resolve_dataset_ref(project_dir, dataset).map_err(|e| {
                workspace_error(ErrorCode::Internal, format!("resolve dataset path: {e}"))
            })?;
            Ok((dataset.clone(), path))
        }
    }
}

/// Resolve a Load node's input, applying the review gate (ADR-038 decision
/// four): a reviewable transform may only be delivered as its accepted subset;
/// pending or deferred rows block the load with a counted reason.
pub(super) fn resolve_load_input(
    project_dir: &Path,
    input: &InputPort,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<PathBuf, WorkspaceError> {
    let (dataset, path) = resolve_input_dataset(project_dir, input, registry)?;
    if let DatasetRef::TransformResult { transform_id, .. } = &dataset {
        if let Some(reviewed) = reviewed_subset(project_dir, transform_id)? {
            return Ok(reviewed);
        }
    }
    Ok(path)
}

/// Stamps `dag_state` into `task_run.dag_state` so the Tauri layer can observe
/// intermediate progress.
pub(super) fn persist_dag_state(
    project_dir: &Path,
    task_run_id: &str,
    state: &DagState,
) -> Result<(), WorkspaceError> {
    let project_dir = project_dir.to_path_buf();
    let task_run_id = task_run_id.to_string();
    let state = state.clone();
    ledger_db::run_sync(&project_dir, move |pool| {
        let task_run_id = task_run_id.clone();
        let state = state.clone();
        Box::pin(async move {
            let value = serde_json::to_value(&state)
                .map_err(|e| ledger_db::DbError::Other(format!("encode dag_state: {e}")))?;
            ledger_db::update_task_run_dag_state(&pool, &task_run_id, value)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}
