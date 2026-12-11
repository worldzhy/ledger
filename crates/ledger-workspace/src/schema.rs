//! Read-only dataset schema inspection through the tabular worker.

use std::path::Path;

use ledger_tabular_protocol::{WorkerQueryInput, WorkerQueryRequest};
use ledger_types::{ColumnSchema, DatasetRef};

use crate::error::{workspace_error, ErrorCode, WorkspaceError};

/// Returns column metadata without retaining rows or creating a transform record.
pub fn inspect(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<Vec<ColumnSchema>, WorkspaceError> {
    let path =
        ledger_parquet_catalog::resolve_dataset_ref(project_dir, table).map_err(|error| {
            workspace_error(
                ErrorCode::InvalidRequest,
                format!("cannot resolve dataset for schema inspection: {error}"),
            )
        })?;
    let staging = ledger_parquet_catalog::query_staging_dir(
        project_dir,
        &ledger_parquet_catalog::new_record_id(),
    )
    .map_err(|error| WorkspaceError::InvalidRequest(error.to_string()))?;
    crate::store::ensure_dir(&staging)?;
    let response = ledger_tabular_client::query(&WorkerQueryRequest {
        sql: String::from("SELECT * FROM source LIMIT 0"),
        inputs: vec![WorkerQueryInput {
            alias: String::from("source"),
            path: path.to_string_lossy().into_owned(),
        }],
        result_path: staging
            .join("schema.parquet")
            .to_string_lossy()
            .into_owned(),
        max_rows: 1,
    });
    let cleanup = std::fs::remove_dir_all(&staging);
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            let _ = cleanup;
            return Err(WorkspaceError::Coded {
                code: error.code,
                message: error.message,
            });
        }
    };
    cleanup?;
    Ok(response.schema)
}
