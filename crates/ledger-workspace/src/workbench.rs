//! Control-plane orchestration of the data workbench.
//!
//! The workbench calls discovery, extraction and diff directly: a click is
//! the intent, so no approval layer runs here. Manifests record
//! `initiatedBy = manual` and nothing is written to the session transcript.

pub mod graph;
pub mod locks;
pub mod watermarks;

pub use ledger_agent_context::{profile, ProfileOptions, TableProfile};

use std::path::Path;

use ledger_types::{
    ArtifactPreview, Catalog, DatasetRef, ExecutionMode, ExtractionBatchSummary, GraphNode,
    Initiator, OutputPort, TaskGraph, TaskRunPhase, TaskRunStatus, TransformAttempt,
    TransformInput, TransformNodeConfig, TransformScript, TransformSpec,
};

use crate::diff::{self, DiffOutcome};
use crate::error::WorkspaceError;
use crate::extraction::{self, ExtractParams};
use crate::preview;
use crate::store;
use crate::transform_runner::TransformRunner;
use ledger_connector_client::ConnectorClient;
#[cfg(test)]
use ledger_connector_client::{ConnectorClientError, HostHealth};
use ledger_parquet_catalog as catalog;
use ledger_settings::credentials::CredentialStore;

/// Runs discovery and replaces the connection's catalog in the project DB.
pub async fn discover(
    project_dir: &Path,
    connection_id: &str,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<Catalog, WorkspaceError> {
    let resolved = ledger_connector_client::access::resolve(
        project_dir,
        connection_id,
        &[],
        client,
        credentials,
    )?;
    extraction::discover(project_dir, &resolved.connection, client, &resolved.auth).await
}

/// Extracts one catalog resource without an incremental watermark override.
///
/// `arguments` carries the source's own call arguments for a schema-on-read
/// source (an MCP data tool such as `{"sql": "SELECT ..."}`); catalogued
/// connector resources pass `None`.
pub async fn extract(
    project_dir: &Path,
    connection_id: &str,
    resource_name: &str,
    arguments: Option<serde_json::Value>,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<ExtractionBatchSummary, WorkspaceError> {
    extract_inner(
        project_dir,
        connection_id,
        resource_name,
        arguments,
        client,
        credentials,
        None,
    )
    .await
}

/// Extracts one resource on behalf of a DAG task run.
pub(crate) async fn extract_for_task_run(
    project_dir: &Path,
    connection_id: &str,
    resource_name: &str,
    arguments: Option<serde_json::Value>,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
    task_run_id: &str,
) -> Result<ExtractionBatchSummary, WorkspaceError> {
    extract_inner(
        project_dir,
        connection_id,
        resource_name,
        arguments,
        client,
        credentials,
        Some(task_run_id.to_string()),
    )
    .await
}

async fn extract_inner(
    project_dir: &Path,
    connection_id: &str,
    resource_name: &str,
    arguments: Option<serde_json::Value>,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
    task_run_id: Option<String>,
) -> Result<ExtractionBatchSummary, WorkspaceError> {
    let resolved = ledger_connector_client::access::resolve(
        project_dir,
        connection_id,
        &[],
        client,
        credentials,
    )?;
    let resource = ledger_connector_client::access::catalog_resource(
        project_dir,
        connection_id,
        resource_name,
    )?;
    let watermark = crate::workbench::watermarks::get_watermark(
        project_dir,
        connection_id,
        &resource.resource,
    )?;

    let record = extraction::extract(
        project_dir,
        client,
        &resolved.auth,
        &ExtractParams {
            connection: &resolved.connection,
            resource: &resource,
            watermark,
            initiator: Initiator::Manual,
            retry_of: None,
            task_run_id,
            arguments,
        },
    )
    .await?;
    Ok(ExtractionBatchSummary::from_record(&record))
}

/// Converts the workbench's alias-based SELECT into the exact immutable COPY
/// script its single-node DAG will execute. Inputs still resolve through the
/// catalog; aliases never become filesystem paths supplied by the renderer.
pub fn manual_transform_source(
    project_dir: &Path,
    sql: &str,
    inputs: &[TransformInput],
) -> Result<String, WorkspaceError> {
    let select = sql.trim().trim_end_matches(';').trim();
    if select.is_empty() {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "SQL must not be empty",
        )));
    }
    let mut rewritten = select.to_string();
    for (index, input) in inputs.iter().enumerate() {
        let alias = input.alias.as_deref().ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("manual SQL inputs require aliases"))
        })?;
        if !alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || !alias
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            return Err(WorkspaceError::InvalidRequest(format!(
                "invalid input alias `{alias}`"
            )));
        }
        let path = catalog::resolve_dataset_ref(project_dir, &input.table)?;
        let container = crate::transform_runner::container_input_path(index, &path);
        let reader = if path.extension().and_then(|value| value.to_str()) == Some("csv") {
            "read_csv"
        } else {
            "read_parquet"
        };
        rewritten = replace_identifier(
            &rewritten,
            alias,
            &format!("{reader}('{}')", container.replace('\'', "''")),
        );
    }
    Ok(format!(
        "COPY ({rewritten}) TO '/work/output.parquet' (FORMAT PARQUET)"
    ))
}

fn replace_identifier(source: &str, identifier: &str, replacement: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(index) = rest.find(identifier) {
        let before = rest[..index].chars().next_back();
        let after = rest[index + identifier.len()..].chars().next();
        let boundary = before.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            && after.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        output.push_str(&rest[..index]);
        if boundary {
            output.push_str(replacement);
        } else {
            output.push_str(identifier);
        }
        rest = &rest[index + identifier.len()..];
    }
    output.push_str(rest);
    output
}

/// Runs manual SQL through the same frozen single-node DAG and TaskRun path as
/// every other transform. The script is already immutable; this function never
/// creates an Adhoc record or invokes a separate query executor.
pub async fn execute(
    project_dir: &Path,
    script: TransformScript,
    inputs: Vec<TransformInput>,
    client: &dyn ConnectorClient,
    runner: &dyn TransformRunner,
) -> Result<TransformAttempt, WorkspaceError> {
    let task_id = ledger_parquet_catalog::new_record_id();
    let task_run_id = ledger_parquet_catalog::new_record_id();
    let node_id = String::from("manual-transform");
    let graph = TaskGraph {
        nodes: vec![GraphNode::Transform(TransformNodeConfig {
            id: node_id.clone(),
            inputs,
            transform: TransformSpec::Script {
                script_id: script.script_id.clone(),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
            output: OutputPort {
                name: script.name.clone(),
                dataset_ref: None,
            },
        })],
        edges: Vec::new(),
    };

    let now = store::now();
    let task = ledger_db::TaskRow {
        task_id: task_id.clone(),
        name: script.name.clone(),
        command: String::new(),
        network: String::from("disabled"),
        origin_run_id: String::new(),
        provenance: Some(serde_json::json!({"template": "manual-sql-transform"})),
        description: script.name.clone(),
        description_revision: 0,
        dag: None,
        dag_description_revision: None,
        status: String::from("exploring"),
        pinned: false,
        created_at: now,
    };
    let project = project_dir.to_path_buf();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move { ledger_db::insert_task(&pool, &task).await })
    })
    .map_err(|error| {
        crate::error::workspace_error(
            crate::error::ErrorCode::Internal,
            format!("create manual transform task: {error}"),
        )
    })?;
    crate::dag::save_candidate(project_dir, &task_id, &graph, 0, None)?;
    crate::task::confirm_dag(
        project_dir,
        &task_id,
        0,
        Some(&crate::dag::graph_hash(&graph)),
    )?;

    let run = ledger_db::TaskRunRow {
        task_run_id: task_run_id.clone(),
        task_id: Some(task_id),
        phase: TaskRunPhase::Deliverable,
        status: TaskRunStatus::Running,
        inputs: None,
        initiated_by: serde_json::json!({"kind": "user"}),
        retry_of: None,
        started_at: store::now(),
        finished_at: None,
        error_code: None,
        plan: None,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref: None,
    };
    let expected_hash = crate::dag::graph_hash(&graph);
    let project = project_dir.to_path_buf();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            ledger_db::insert_deliverable_task_run(&pool, &run, &expected_hash).await
        })
    })
    .map_err(|error| {
        crate::error::workspace_error(
            crate::error::ErrorCode::Internal,
            format!("create manual transform TaskRun: {error}"),
        )
    })?;

    let execution = crate::executor::execute_graph(
        client,
        project_dir,
        runner,
        &graph,
        ExecutionMode::Full,
        &task_run_id,
        None,
    )
    .await;
    let succeeded = execution.is_ok();
    let project = project_dir.to_path_buf();
    let run_id = task_run_id.clone();
    let finished_at = store::now();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &run_id,
                if succeeded {
                    TaskRunStatus::Completed
                } else {
                    TaskRunStatus::Failed
                },
                Some(&finished_at),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
        })
    })
    .map_err(|error| {
        crate::error::workspace_error(
            crate::error::ErrorCode::Internal,
            format!("settle manual transform TaskRun: {error}"),
        )
    })?;

    crate::transform::list(project_dir)
        .map_err(WorkspaceError::from)?
        .into_iter()
        .find(|record| record.parent_run_id == task_run_id)
        .map(|record| TransformAttempt {
            record,
            message: None,
        })
        .ok_or_else(|| {
            crate::error::workspace_error(
                crate::error::ErrorCode::Internal,
                "manual transform completed without a declared TransformRecord",
            )
        })
}

/// Settles deliverable runs that a dead host process left `running`.
///
/// A run executes inline in its IPC command, so a crash or a quit mid-run
/// leaves a row claiming `running` forever: `task_run_cancel` only accepts
/// `awaiting_confirmation`, so no command can ever clean it up. Recovery marks
/// the run `cancelled` and cancels its pending sinks — otherwise a later start
/// would wait for an approval that can never arrive. Idempotent.
pub fn settle_interrupted_runs(project_dir: &Path) -> Result<Vec<String>, WorkspaceError> {
    let running = ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move {
            ledger_db::list_task_runs_by_status(&pool, ledger_db::TaskRunStatus::Running)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        crate::error::workspace_error(crate::error::ErrorCode::Internal, format!("ledger.db: {e}"))
    })?;

    let mut settled = Vec::new();
    for row in running {
        let finished_at = store::now();
        let run_id = row.task_run_id;
        let id = run_id.clone();
        let finished = finished_at.clone();
        ledger_db::run_sync(project_dir, move |pool| {
            Box::pin(async move {
                ledger_db::cancel_pending_deliverables(&pool, &run_id, &finished)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
                ledger_db::update_task_run_status(
                    &pool,
                    &run_id,
                    ledger_db::TaskRunStatus::Cancelled,
                    Some(&finished),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
                Ok(())
            })
        })
        .map_err(|e| {
            crate::error::workspace_error(
                crate::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            )
        })?;
        settled.push(id);
    }
    Ok(settled)
}

/// Runs one diff and always returns a record, succeeded or failed.
pub fn diff(
    project_dir: &Path,
    left: DatasetRef,
    right: DatasetRef,
    key_columns: Option<Vec<String>>,
) -> Result<DiffOutcome, WorkspaceError> {
    diff::diff(
        project_dir,
        diff::DiffParams {
            left,
            right,
            key_columns,
            initiator: Initiator::Manual,
            retry_of: None,
        },
    )
}

/// Resolves a batch through its manifest and previews the file it names.
pub fn preview_table(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<ArtifactPreview, WorkspaceError> {
    let path = catalog::resolve_dataset_ref(project_dir, table)?;
    let display = store::relative_path(project_dir, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

/// Previews the verified result file of one diff.
pub fn preview_diff(project_dir: &Path, diff_id: &str) -> Result<ArtifactPreview, WorkspaceError> {
    let path = catalog::resolve_diff_result(project_dir, diff_id)?;
    let display = store::relative_path(project_dir, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

#[cfg(test)]
mod tests;
