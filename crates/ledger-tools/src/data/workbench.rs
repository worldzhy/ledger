//! Control-plane orchestration of the data workbench.
//!
//! The workbench calls discovery, extraction and diff directly: a click is
//! the intent, so no approval layer runs here. Manifests record
//! `initiatedBy = manual` and nothing is written to the session transcript.

use std::path::Path;

use ledger_core::{
    ArtifactPreview, Catalog, Connection, ExtractionBatchSummary, Initiator, QueryInput, TableRef,
};

use crate::config;
use crate::connector_client::ConnectorClient;
use crate::credentials::CredentialStore;
use crate::dataset;
use crate::diff::{self, DiffOutcome};
use crate::error::{data_error, ErrorCode, ToolError};
use crate::extraction::{self, ExtractParams};
use crate::preview;
use crate::query::{self, QueryOutcome};
use crate::store;

fn auth(connection: &Connection, credentials: &dyn CredentialStore) -> Result<String, ToolError> {
    if connection.credential_ref.is_empty() {
        return Ok(String::new());
    }
    credentials.get(&connection.credential_ref)
}

/// Runs discovery and records the catalog next to the connection.
pub async fn discover(
    workspace: &Path,
    connection_id: &str,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<Catalog, ToolError> {
    let connection = config::resolve_connection(workspace, connection_id)?;
    let auth = auth(&connection, credentials)?;
    extraction::discover(workspace, &connection, client, &auth).await
}

/// Extracts one catalog resource without an incremental cursor override.
pub async fn extract(
    workspace: &Path,
    connection_id: &str,
    resource_name: &str,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<ExtractionBatchSummary, ToolError> {
    let connection = config::resolve_connection(workspace, connection_id)?;
    let catalog = dataset::read_catalog(workspace, connection_id)?.ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "catalog is missing; discover the connection first",
        )
    })?;
    let resource = catalog
        .resources
        .into_iter()
        .find(|entry| entry.resource == resource_name)
        .ok_or_else(|| {
            data_error(
                ErrorCode::ResourceNotFound,
                format!("resource `{resource_name}` is not in the catalog"),
            )
        })?;
    let auth = auth(&connection, credentials)?;
    let cursor = dataset::load_cursors(workspace, connection_id)?
        .cursors
        .into_iter()
        .find(|entry| entry.resource == resource.resource)
        .map(|entry| entry.cursor);

    let record = extraction::extract(
        workspace,
        client,
        &auth,
        &ExtractParams {
            connection: &connection,
            resource: &resource,
            cursor,
            initiator: Initiator::Manual,
            retry_of: None,
            run_id: None,
        },
    )
    .await?;
    Ok(ExtractionBatchSummary::from_record(&record))
}

/// Runs one local SQL query and always returns a record, succeeded or failed.
pub fn query(
    workspace: &Path,
    sql: String,
    inputs: Vec<QueryInput>,
    max_rows: Option<u64>,
) -> Result<QueryOutcome, ToolError> {
    query::query(
        workspace,
        query::QueryParams {
            sql,
            inputs,
            max_rows: max_rows.unwrap_or(query::DEFAULT_MAX_ROWS),
            initiator: Initiator::Manual,
        },
    )
}

/// Runs one diff and always returns a record, succeeded or failed.
pub fn diff(
    workspace: &Path,
    left: TableRef,
    right: TableRef,
    key_columns: Option<Vec<String>>,
) -> Result<DiffOutcome, ToolError> {
    diff::diff(
        workspace,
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
pub fn preview_table(workspace: &Path, table: &TableRef) -> Result<ArtifactPreview, ToolError> {
    let path = dataset::resolve_table_ref(workspace, table)?;
    let display = store::relative_path(workspace, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

/// Previews the verified result file of one diff.
pub fn preview_diff(workspace: &Path, diff_id: &str) -> Result<ArtifactPreview, ToolError> {
    let path = dataset::resolve_diff_result(workspace, diff_id)?;
    let display = store::relative_path(workspace, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

#[cfg(test)]
mod tests;
