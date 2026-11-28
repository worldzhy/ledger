//! User-selected prompt commands and skills. Loading these definitions never
//! grants additional tool permissions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum PromptCapabilitySource {
    Global,
    Project,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum PromptCapabilityKind {
    Command,
    Skill,
}

/// Editable Markdown definition from a settings panel.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapabilityInput {
    pub kind: PromptCapabilityKind,
    pub source: PromptCapabilitySource,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub content: String,
    /// Previous file/directory slug when renaming an existing definition.
    pub previous_slug: Option<String>,
}

/// One Markdown-backed command or skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapability {
    /// Stable ID including its source, e.g. `project:data-quality`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: PromptCapabilitySource,
    /// Markdown body without frontmatter.
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapabilities {
    pub commands: Vec<PromptCapability>,
    pub skills: Vec<PromptCapability>,
}
