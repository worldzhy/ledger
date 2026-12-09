use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Granularity of the workspace snapshot taken before a run (ADR-004).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotGranularity {
    Full,
}

/// Workspace snapshot captured before a run started.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotInfo {
    pub id: String,
    pub granularity: SnapshotGranularity,
    /// Absolute path of the snapshot directory.
    pub path: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

/// Disk usage of the snapshots kept for one workspace.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotUsage {
    pub count: u64,
    pub bytes: u64,
}
