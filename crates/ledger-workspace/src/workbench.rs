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
    ArtifactPreview, Catalog, DatasetRef, ExtractionBatchSummary, Initiator, TransformInput,
    TransformScript,
};

use crate::diff::{self, DiffOutcome};
use crate::error::WorkspaceError;
use crate::extraction::{self, ExtractParams};
use crate::preview;
use crate::query::{self, QueryOutcome};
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

/// Runs one ad-hoc transform and always returns a record, succeeded or failed.
pub async fn execute(
    project_dir: &Path,
    script: TransformScript,
    source: String,
    inputs: Vec<TransformInput>,
    max_rows: Option<u64>,
    runner: &dyn TransformRunner,
) -> Result<QueryOutcome, WorkspaceError> {
    query::execute(
        project_dir,
        runner,
        query::QueryParams {
            script,
            source,
            inputs,
            max_rows: max_rows.unwrap_or(query::DEFAULT_MAX_ROWS),
            initiator: Initiator::Manual,
        },
    )
    .await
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
