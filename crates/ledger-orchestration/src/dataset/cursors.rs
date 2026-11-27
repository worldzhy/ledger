use std::path::Path;

use ledger_core::ExtractionCursor;
use serde::{Deserialize, Serialize};

use crate::error::DataError;
use crate::store;

use super::cursors_file;

/// Persisted cursors of one connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CursorsFile {
    pub version: u32,
    pub cursors: Vec<ExtractionCursor>,
}

impl Default for CursorsFile {
    fn default() -> Self {
        Self {
            version: 1,
            cursors: Vec::new(),
        }
    }
}

pub fn load_cursors(workspace: &Path, connection_id: &str) -> Result<CursorsFile, DataError> {
    store::read_json(&cursors_file(workspace, connection_id)?)
}

/// Replaces the cursor of one `(connection, resource)` pair.
pub fn save_cursor(workspace: &Path, cursor: ExtractionCursor) -> Result<(), DataError> {
    let path = cursors_file(workspace, &cursor.connection_id)?;
    let mut file: CursorsFile = store::read_json(&path)?;
    match file
        .cursors
        .iter_mut()
        .find(|entry| entry.resource == cursor.resource)
    {
        Some(entry) => *entry = cursor,
        None => file.cursors.push(cursor),
    }
    store::write_json(&path, &file)
}
