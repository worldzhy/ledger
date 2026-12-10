use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::compute::{EngineCandidate, EngineKind, ResourceLimits, SelfCheckReport};
use crate::project::ProjectDirSummary;
use crate::run::RunRecord;
use crate::settings::{LanguagePreference, Locale};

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
    /// Parent directory used for every newly created project.
    pub projects_root: String,
    pub project_dir_summary: Option<ProjectDirSummary>,
    pub limits: ResourceLimits,
    pub runs: Vec<RunRecord>,
    /// User-stored language preference (ADR-017 decision one).
    pub language: LanguagePreference,
    /// Resolved effective locale (ADR-017 decision two).
    pub locale: Locale,
}
