//! Cross-domain record references and initiator types (ADR-014).
//!
//! `RecordRef` identifies any persisted record (extraction / diff / transform)
//! without importing the record's own type; `Initiator` tags who triggered a
//! data event.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Kind of a persisted record that can be referenced from another record.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum RecordKind {
    Extraction,
    Diff,
    Transform,
}

/// A typed reference to one persisted record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RecordRef {
    pub kind: RecordKind,
    pub id: String,
}

/// Who triggered a data event (ADR-014 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum Initiator {
    Agent {
        session_id: String,
        tool_call_id: String,
    },
    Manual,
}
