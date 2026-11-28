//! Domain types shared by the application, the execution engine and the
//! generated TypeScript bindings. Rust is the single source of truth: the
//! `export-types` binary derives TypeScript types and JSON Schema from these
//! definitions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::data::{AnalysisAttempt, WriteBackPlan, WriteBackRecord};

/// How the user wants the interface to be localized (ADR-017 decision one).
///
/// `System` follows the host locale at startup; `Chinese` / `English` pin the
/// interface. Stored in the application config, never in a project directory.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum LanguagePreference {
    #[default]
    System,
    Chinese,
    English,
}

/// The resolved, effective language the interface renders in (ADR-017
/// decision two).
///
/// Unlike `LanguagePreference` this never contains `System`: it is resolved
/// once at startup by the host and re-resolved on an in-app switch.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum Locale {
    Chinese,
    English,
}

impl Locale {
    /// `zh-CN` for `Chinese`, `en` for `English` — used to set
    /// `document.documentElement.lang` (ADR-017 decision six).
    pub fn html_lang(self) -> &'static str {
        match self {
            Locale::Chinese => "zh-CN",
            Locale::English => "en",
        }
    }
}

/// Container engine that runs generated code.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum EngineKind {
    Docker,
    Podman,
}

impl EngineKind {
    pub fn binary(self) -> &'static str {
        match self {
            EngineKind::Docker => "docker",
            EngineKind::Podman => "podman",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EngineKind::Docker => "Docker",
            EngineKind::Podman => "Podman",
        }
    }
}

/// Result of probing one engine on the host.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct EngineCandidate {
    pub kind: EngineKind,
    /// Server version reported by the engine daemon.
    pub version: String,
    pub available: bool,
    /// Human readable detail, used when the engine is missing or not ready.
    pub detail: String,
}

/// Network policy applied to the execution stage.
///
/// Execution is offline by default (ADR-010); enabling it is an explicit
/// per-run decision recorded in the run record.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum NetworkPolicy {
    Enabled,
    #[default]
    Disabled,
}

/// Resource ceilings applied to one execution.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ResourceLimits {
    pub memory_bytes: u64,
    pub cpu_count: u32,
    pub time_limit_seconds: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        ResourceLimits {
            memory_bytes: 2 * 1024 * 1024 * 1024,
            cpu_count: 2,
            time_limit_seconds: 300,
        }
    }
}

/// One bind mount handed to the container.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct MountSpec {
    pub host_path: String,
    pub container_path: String,
    pub read_only: bool,
}

/// One step of the first-start capability self-check.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SelfCheckStep {
    /// Stable identifier, translated by the interface layer.
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

/// Result of the first-start self-check container (ADR-003).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SelfCheckReport {
    pub engine: EngineKind,
    pub engine_version: String,
    pub image: String,
    pub image_digest: String,
    pub passed: bool,
    pub steps: Vec<SelfCheckStep>,
    pub checked_at: String,
}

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

/// Dependency ecosystem prepared before a run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum DependencyKind {
    Python,
}

/// Dependencies assembled before a run (ADR-003).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DependencyInfo {
    pub kind: DependencyKind,
    /// Manifest file name inside the workspace.
    pub manifest_path: String,
    /// Lock file name inside the workspace.
    pub lock_path: String,
    /// Hash of the generated lock file.
    pub lock_hash: String,
    /// Container platform the cache entry belongs to, e.g. `linux/arm64`.
    pub platform: String,
    /// Package index the dependencies came from.
    pub package_index: String,
    /// Cache key derived from lock hash, image digest and platform.
    pub cache_key: String,
    pub cache_hit: bool,
    pub duration_ms: u64,
    pub lock_log: Option<OutputStream>,
    pub install_log: Option<OutputStream>,
}

/// A captured output stream. Content above the inline limit is kept on disk
/// and only the path is returned (ADR-006).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OutputStream {
    /// Absolute path of the captured file.
    pub path: String,
    /// Content when it fits the inline limit, otherwise `null`.
    pub inline: Option<String>,
    pub bytes: u64,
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
    /// Outcome of the write-back two-gate chain; analysis-only runs have none.
    #[serde(default)]
    pub write_back: Option<WriteBackRecord>,
}

/// Outcome of running a saved task: the run plus the analysis attempt the run
/// registered, when the task declares an analysis flow (ADR-016).
///
/// The attempt carries the human-readable failure detail that the persisted
/// manifest intentionally does not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskRunOutcome {
    pub run: RunRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<AnalysisAttempt>,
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

/// One declared input parameter of a task-defined analysis flow (ADR-016 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskParameter {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// Declares that running a task produces a reviewable analysis result
/// (ADR-016 decisions two and three).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskAnalysisSpec {
    pub name: String,
    pub requires_review: bool,
    /// Workspace-relative path the run writes its result Parquet to.
    pub result_path: String,
    /// Optional workspace-relative path for per-row evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_path: Option<String>,
    /// Optional workspace-relative path to a JSON manifest of `AnalysisInput`
    /// refs the run consumed; the control plane validates them before
    /// registering the record (ADR-016 stage 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs_path: Option<String>,
    /// Workspace-relative files that make up the flow implementation. Their
    /// contents join `command` in the recorded script hash, so editing a
    /// script changes the flow version (ADR-016 decision two).
    #[serde(default)]
    pub implementation_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<TaskParameter>,
    /// When set, running this task also writes processed results back to the
    /// declared production connection (ADR-019 decision one addendum).
    ///
    /// `None` is a pure analysis task; `Some` is a write-back task whose
    /// target is fixed at task creation and frozen into the task snapshot.
    /// Every execution still runs the full dry-run → approval → pre-execution
    /// recheck → post-execution reconciliation gate — the snapshot never
    /// skips it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_back_plan: Option<WriteBackPlan>,
}

/// A successful run saved for repeat use.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RepeatableTask {
    pub id: String,
    pub name: String,
    pub command: String,
    pub network: NetworkPolicy,
    /// Run this task was frozen from.
    pub origin_run_id: String,
    pub created_at: String,
    /// When set, running this task registers a reviewable analysis result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<TaskAnalysisSpec>,
}

/// One data file the conversation may reference, as listed from the project directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    pub path: String,
    pub bytes: u64,
    pub modified_at: String,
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

/// Summary of the selected project directory.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDirSummary {
    pub path: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

/// Everything the first screen needs to render.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub engines: Vec<EngineCandidate>,
    pub selected_engine: Option<EngineKind>,
    pub base_image: String,
    pub image_ready: bool,
    pub image_digest: Option<String>,
    pub self_check: Option<SelfCheckReport>,
    pub project_dir: Option<String>,
    /// Known project directories, most recently opened first.
    pub projects: Vec<String>,
    pub project_dir_summary: Option<ProjectDirSummary>,
    pub limits: ResourceLimits,
    pub runs: Vec<RunRecord>,
    /// User-stored language preference (ADR-017 decision one).
    pub language: LanguagePreference,
    /// Resolved effective locale (ADR-017 decision two).
    pub locale: Locale,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_network_is_offline_by_default() {
        assert_eq!(NetworkPolicy::default(), NetworkPolicy::Disabled);
    }
}
