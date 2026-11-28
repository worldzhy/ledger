//! Control-plane orchestration of the data workbench.
//!
//! The workbench calls discovery, extraction and diff directly: a click is
//! the intent, so no approval layer runs here. Manifests record
//! `initiatedBy = manual` and nothing is written to the session transcript.

pub mod graph;
pub mod locks;
pub mod tasks;
pub mod watermarks;

pub use ledger_agent_context::{profile, ProfileOptions, TableProfile};

use std::path::Path;

use ledger_types::{
    ArtifactPreview, Catalog, ExtractionBatchSummary, Initiator, QueryInput, TableRef,
};

use crate::credentials::CredentialStore;
use crate::dataset;
use crate::diff::{self, DiffOutcome};
use crate::error::DataError;
use crate::extraction::{self, ExtractParams};
use crate::preview;
use crate::query::{self, QueryOutcome};
use crate::store;
use ledger_connector_client::{ConnectorClient, ConnectorClientError, HostHealth};

/// Runs discovery and records the catalog next to the connection.
pub async fn discover(
    workspace: &Path,
    connection_id: &str,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<Catalog, DataError> {
    let resolved = ledger_connector_client::access::resolve(
        workspace,
        connection_id,
        &[],
        client,
        credentials,
    )?;
    extraction::discover(workspace, &resolved.connection, client, &resolved.auth).await
}

/// Extracts one catalog resource without an incremental watermark override.
pub async fn extract(
    workspace: &Path,
    connection_id: &str,
    resource_name: &str,
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<ExtractionBatchSummary, DataError> {
    let resolved = ledger_connector_client::access::resolve(
        workspace,
        connection_id,
        &[],
        client,
        credentials,
    )?;
    let resource =
        ledger_connector_client::access::catalog_resource(workspace, connection_id, resource_name)?;
    let watermark =
        crate::workbench::watermarks::get_watermark(workspace, connection_id, &resource.resource)?;

    let record = extraction::extract(
        workspace,
        client,
        &resolved.auth,
        &ExtractParams {
            connection: &resolved.connection,
            resource: &resource,
            watermark,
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
) -> Result<QueryOutcome, DataError> {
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
) -> Result<DiffOutcome, DataError> {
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
pub fn preview_table(workspace: &Path, table: &TableRef) -> Result<ArtifactPreview, DataError> {
    let path = dataset::resolve_table_ref(workspace, table)?;
    let display = store::relative_path(workspace, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

/// Previews the verified result file of one diff.
pub fn preview_diff(workspace: &Path, diff_id: &str) -> Result<ArtifactPreview, DataError> {
    let path = dataset::resolve_diff_result(workspace, diff_id)?;
    let display = store::relative_path(workspace, &path);
    preview::read_parquet(&path, display, preview::MAX_ROWS)
}

#[cfg(test)]
mod tests;
