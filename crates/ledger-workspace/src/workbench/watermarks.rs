//! Watermark persistence (ADR-029: now ledger.db, was watermarks.json).

use std::path::Path;

use ledger_types::ExtractionWatermark;
use serde::{Deserialize, Serialize};

use crate::error::{data_error, DataError, ErrorCode};

/// Persisted watermarks of one connection (view over ledger.db).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WatermarksFile {
    pub version: u32,
    pub watermarks: Vec<ExtractionWatermark>,
}

impl Default for WatermarksFile {
    fn default() -> Self {
        Self {
            version: 1,
            watermarks: Vec::new(),
        }
    }
}

/// Reads all watermarks of one connection from ledger.db.
pub fn read_connection_watermarks(
    project_dir: &Path,
    connection_id: &str,
) -> Result<WatermarksFile, DataError> {
    let connection_id = connection_id.to_string();
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        let connection_id = connection_id.clone();
        Box::pin(async move {
            ledger_db::list_watermarks_db(&pool, &connection_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let watermarks = rows
        .into_iter()
        .map(|row| ExtractionWatermark {
            connection_id: row.connection_id,
            resource: row.resource,
            watermark: row.watermark,
            updated_at: row.updated_at,
            last_extraction_id: row.last_extraction_id,
        })
        .collect();
    Ok(WatermarksFile {
        version: 1,
        watermarks,
    })
}

/// Writes the whole watermarks file of one connection.
/// ADR-029: upserts each row into ledger.db.
pub fn write_connection_watermarks(
    project_dir: &Path,
    connection_id: &str,
    file: &WatermarksFile,
) -> Result<(), DataError> {
    let connection_id = connection_id.to_string();
    let watermarks = file.watermarks.clone();
    ledger_db::run_sync(project_dir, move |pool| {
        let connection_id = connection_id.clone();
        Box::pin(async move {
            for w in &watermarks {
                ledger_db::upsert_watermark_db(
                    &pool,
                    &connection_id,
                    &w.resource,
                    &w.watermark,
                    w.last_extraction_id.as_deref(),
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            }
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Reads the stored watermark of one `(connection, resource)` pair.
pub fn get_watermark(
    project_dir: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Option<serde_json::Value>, DataError> {
    let connection_id = connection_id.to_string();
    let resource = resource.to_string();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let connection_id = connection_id.clone();
        let resource = resource.clone();
        Box::pin(async move {
            ledger_db::get_watermark_db(&pool, &connection_id, &resource)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    Ok(row.map(|r| r.watermark))
}

/// Replaces the watermark of one `(connection, resource)` pair.
pub fn upsert_watermark(
    project_dir: &Path,
    watermark: ExtractionWatermark,
) -> Result<(), DataError> {
    ledger_db::run_sync(project_dir, move |pool| {
        let connection_id = watermark.connection_id.clone();
        let resource = watermark.resource.clone();
        let wm = watermark.watermark.clone();
        let last = watermark.last_extraction_id.clone();
        Box::pin(async move {
            ledger_db::upsert_watermark_db(
                &pool,
                &connection_id,
                &resource,
                &wm,
                last.as_deref(),
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}
