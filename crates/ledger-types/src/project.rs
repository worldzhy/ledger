use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One data file the conversation may reference, as listed from the project directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    pub path: String,
    pub bytes: u64,
    pub modified_at: String,
}

/// Metadata for one immutable external file imported into the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportedFile {
    pub imported_file_id: String,
    pub filename: String,
    pub content_hash: String,
    pub size_bytes: u64,
    pub format: String,
    pub imported_at: String,
}

/// Current projection of an application-managed generated file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedFile {
    pub logical_path: String,
    pub current_hash: String,
    pub size_bytes: u64,
    pub source: String,
    pub updated_at: String,
}

/// Summary of the selected project directory.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDirSummary {
    pub path: String,
    pub file_count: u64,
    pub total_bytes: u64,
}
