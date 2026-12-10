use std::path::Path;

use ledger_connector_client::ConnectorClient;
use ledger_error_codes::ErrorCode;
use ledger_types::{ConnectorSource, DatasetRef};

use crate::error::{workspace_error, WorkspaceError};
use ledger_parquet_catalog as catalog;

use super::runtime::NodeRuntime;

/// Extract node execution — pulls one connector resource into a fresh,
/// immutable extraction batch and hands its parquet path downstream.
///
/// Reuses `workbench::extract`, so an extract node gets the same guarantees as
/// the manual path: catalog lookup, incremental watermark, staged-and-verified
/// shards, an immutable committed batch, and watermark advance.
///
/// An MCP source names a connection and one of its data tools; the tool's
/// arguments (for Snowflake, the SQL statement) ride the request and the
/// batch schema is read off the returned rows, since an MCP data tool defines
/// its own shape.
pub(super) async fn execute_extract(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    config: &ledger_types::ExtractNodeConfig,
    task_run_id: &str,
) -> Result<NodeRuntime, WorkspaceError> {
    if let ConnectorSource::ImportedFile {
        imported_file_id,
        sha256,
    } = &config.connector
    {
        let dataset = DatasetRef::ImportedFile {
            imported_file_id: imported_file_id.clone(),
            sha256: sha256.clone(),
        };
        let output_path = catalog::resolve_dataset_ref(project_dir, &dataset)?;
        return Ok(NodeRuntime {
            dataset,
            output_path,
        });
    }

    let (connection_id, resource, arguments) = match &config.connector {
        ConnectorSource::Connector {
            connection_id,
            resource,
        } => (connection_id, resource, None),
        ConnectorSource::Mcp {
            connection_id,
            tool,
            arguments,
        } => (connection_id, tool, Some(arguments.clone())),
        ConnectorSource::ImportedFile { .. } => unreachable!("handled above"),
    };

    let batch = crate::workbench::extract_for_task_run(
        project_dir,
        connection_id,
        resource,
        arguments,
        client,
        &ledger_settings::credentials::KeychainStore::new(),
        task_run_id,
    )
    .await
    .map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("extract node `{}` failed: {e}", config.id),
        )
    })?;

    // The committed batch names an immutable parquet blob; resolve it so the
    // downstream transform/load can read the file directly.
    let dataset = DatasetRef::ExtractionBatch {
        connection_id: batch.connection_id.clone(),
        resource: batch.resource.clone(),
        extraction_id: batch.extraction_id.clone(),
    };
    let output_path = catalog::resolve_dataset_ref(project_dir, &dataset)?;
    Ok(NodeRuntime {
        dataset,
        output_path,
    })
}
