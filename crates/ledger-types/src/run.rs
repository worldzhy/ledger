use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::compute::{
    DependencyInfo, EngineKind, MountSpec, NetworkPolicy, OutputStream, ResourceLimits,
};
use crate::data::DeliverRecord;
use crate::snapshot::SnapshotInfo;

/// What kind of change a run produced on a workspace file.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ArtifactChange {
    Created,
    Modified,
}

/// A file produced or changed by one run.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    /// Path relative to the workspace root.
    pub path: String,
    pub size_bytes: u64,
    pub content_hash: String,
    pub change: ArtifactChange,
}

/// Complete record of one execution (ADR-006).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub id: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub engine: EngineKind,
    pub engine_version: String,
    pub image: String,
    pub image_digest: String,
    pub mounts: Vec<MountSpec>,
    pub network: NetworkPolicy,
    pub limits: ResourceLimits,
    pub command: String,
    /// Task that triggered this run, when re-running a saved task.
    #[serde(default)]
    pub task_id: Option<String>,
    pub working_directory: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: OutputStream,
    pub stderr: OutputStream,
    pub artifacts: Vec<Artifact>,
    /// Combined hash over all artifacts of this run.
    pub content_hash: String,
    /// Hash of the dependency lock file found in the workspace, if any.
    pub dependency_lock_hash: Option<String>,
    /// Directory holding the record and captured streams.
    pub run_directory: String,
    /// Workspace snapshot taken before the run; older records have none.
    #[serde(default)]
    pub snapshot: Option<SnapshotInfo>,
    /// Dependencies installed before the run; older records have none.
    #[serde(default)]
    pub dependencies: Option<DependencyInfo>,
    /// Outcome of the project check list; older records have none.
    #[serde(default)]
    pub verification: Option<VerificationResult>,
    /// Outcome of the deliver two-gate chain; transform-only runs have none.
    #[serde(default)]
    pub deliver: Option<DeliverRecord>,
}

/// Outcome of one declared check (ADR-009).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum CheckStatus {
    Passed,
    Failed,
    Error,
}

/// Result of one rule from `ledger.checks.json`.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CheckRuleResult {
    /// Zero-based position in the rule list.
    pub index: usize,
    /// Rule kind, e.g. `rowCountConserved`.
    pub rule: String,
    /// Files and columns the rule looked at.
    pub target: String,
    pub status: CheckStatus,
    pub detail: String,
}

/// Trust verdict for one run, produced only by executing the check list.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct VerificationResult {
    /// Hash of the rules copy captured before the run started.
    pub rules_hash: String,
    /// Workspace-relative path of that copy.
    pub rules_path: String,
    /// False when the run produced no artifacts, so checks were not applied.
    #[serde(default = "default_true")]
    pub applicable: bool,
    pub passed: bool,
    pub evaluated_at: String,
    pub duration_ms: u64,
    pub rules: Vec<CheckRuleResult>,
}

/// Default for verdict flags added after the first records were written.
fn default_true() -> bool {
    true
}

/// How the interface should render a bounded artifact preview.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum PreviewKind {
    Table,
    Text,
    Binary,
}

/// Bounded preview of one artifact; bulk data stays on disk (ADR-006).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactPreview {
    pub path: String,
    pub kind: PreviewKind,
    pub bytes: u64,
    pub truncated: bool,
    pub text: Option<String>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// Request for one execution, sent from the interface layer.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub project_dir: String,
    pub command: String,
    pub network: NetworkPolicy,
    pub limits: ResourceLimits,
    /// Task that triggered this run, when re-running a saved task.
    #[serde(default)]
    pub task_id: Option<String>,
    /// Pre-generated run identity. When absent the execution layer builds one,
    /// so asynchronous triggers can hand the caller the id before the run starts.
    #[serde(default)]
    pub run_id: Option<String>,
}
