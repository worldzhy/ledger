use std::path::Path;

use ledger_types::ExtractionWatermark;
use serde::{Deserialize, Serialize};

use crate::error::DataError;
use crate::store;

use crate::dataset::watermarks_file;

/// Persisted watermarks of one connection.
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

/// Reads the watermarks file of one connection.
pub fn read_connection_watermarks(
    project_dir: &Path,
    connection_id: &str,
) -> Result<WatermarksFile, DataError> {
    store::read_json(&watermarks_file(project_dir, connection_id)?)
}

/// Writes the whole watermarks file of one connection.
pub fn write_connection_watermarks(
    project_dir: &Path,
    connection_id: &str,
    file: &WatermarksFile,
) -> Result<(), DataError> {
    store::write_json(&watermarks_file(project_dir, connection_id)?, &file)
}

/// Reads the stored watermark of one `(connection, resource)` pair.
pub fn get_watermark(
    project_dir: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Option<serde_json::Value>, DataError> {
    let file = read_connection_watermarks(project_dir, connection_id)?;
    Ok(file
        .watermarks
        .into_iter()
        .find(|entry| entry.resource == resource)
        .map(|entry| entry.watermark))
}

/// Replaces the watermark of one `(connection, resource)` pair.
pub fn upsert_watermark(
    project_dir: &Path,
    watermark: ExtractionWatermark,
) -> Result<(), DataError> {
    let path = watermarks_file(project_dir, &watermark.connection_id)?;
    let mut file: WatermarksFile = store::read_json(&path)?;
    match file
        .watermarks
        .iter_mut()
        .find(|entry| entry.resource == watermark.resource)
    {
        Some(entry) => *entry = watermark,
        None => file.watermarks.push(watermark),
    }
    store::write_json(&path, &file)
}
