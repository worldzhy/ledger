use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_network_is_offline_by_default() {
        assert_eq!(NetworkPolicy::default(), NetworkPolicy::Disabled);
    }
}
