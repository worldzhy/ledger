//! Project-defined transform run domain models (ADR-016, ADR-040).
//!
//! A [`TransformRecord`] is a sibling aggregate of [`crate::data::DiffRecord`],
//! not a subtype: it owns a named, hashed implementation, content-fixed inputs,
//! an optional two-phase review workflow (ADR-040), and a semantic hash that
//! pins the result for replay.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use ledger_error_codes::ErrorCode;

use super::extraction::DatasetRef;
use super::logical::ColumnSchema;
use super::refs::{Initiator, RecordRef};

/// Result column carrying the per-row review state (ADR-016 decision four).
///
/// This column is the transform's immutable initial marker (always `"pending"`).
/// The current row state is derived from `review_entry` (ADR-040 decision four).
pub const REVIEW_STATUS_COLUMN: &str = "_review_status";

/// Result column carrying the stable per-row identity that review actions
/// reference. Reviewable transforms must write it into their result (ADR-016
/// decision four: row order is not a reference).
pub const REVIEW_ROW_ID_COLUMN: &str = "_row_id";

/// Result column carrying the transform's per-row determination (ADR-040
/// decision two). Written by the transform at output time; immutable.
pub const DETERMINATION_COLUMN: &str = "_determination";

/// Source language of an immutable transform definition.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ScriptLanguage {
    Sql,
    Python,
}

impl ScriptLanguage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Python => "python",
        }
    }

    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "sql" => Ok(Self::Sql),
            "python" => Ok(Self::Python),
            _ => Err(format!("unknown script language `{value}`")),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Python => "py",
        }
    }
}

/// A named, immutable transform definition. Execution creates a separate
/// [`TransformRecord`]; the definition itself has no lifecycle status.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformScript {
    pub script_id: String,
    pub name: String,
    pub language: ScriptLanguage,
    pub script_hash: String,
    pub created_at: String,
}

/// How a transform run came to exist: a one-off script the agent or the user
/// issued, or a node declared in a task DAG. Both persist the same authority
/// record so downstream stages treat them identically.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TransformKind {
    /// One-off SQL over named inputs; `max_rows` caps the result.
    Adhoc,
    /// A node of a finalized task DAG, executed for one task run.
    Declared,
}

impl TransformKind {
    /// Value stored in `transform_run.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            TransformKind::Adhoc => "adhoc",
            TransformKind::Declared => "declared",
        }
    }

    /// Decodes the stored column value without promoting unknown data.
    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "adhoc" => Ok(TransformKind::Adhoc),
            "declared" => Ok(TransformKind::Declared),
            _ => Err(format!("unknown transform kind `{value}`")),
        }
    }
}

/// Lifecycle state of one project-defined transform run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TransformStatus {
    Succeeded,
    Failed,
}

impl TransformStatus {
    /// Value stored in `transform_run.status`.
    pub fn as_str(self) -> &'static str {
        match self {
            TransformStatus::Succeeded => "succeeded",
            TransformStatus::Failed => "failed",
        }
    }

    /// Decodes the stored column value without promoting unknown data.
    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "succeeded" => Ok(TransformStatus::Succeeded),
            "failed" => Ok(TransformStatus::Failed),
            _ => Err(format!("unknown transform status `{value}`")),
        }
    }
}

/// Transform's per-row determination (ADR-040 decision two).
///
/// Written by the transform at output time into [`DETERMINATION_COLUMN`].
/// Immutable — reviewer actions never modify it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum Determination {
    /// The transform produced a definitive result for this row.
    Determined,
    /// The transform could not produce a definitive result.
    Undetermined,
}

impl Determination {
    /// Value stored in the reserved column.
    pub fn label(self) -> &'static str {
        match self {
            Determination::Determined => "determined",
            Determination::Undetermined => "undetermined",
        }
    }

    /// Decodes the stored column value.
    pub fn from_label(value: &str) -> Self {
        match value {
            "undetermined" => Determination::Undetermined,
            _ => Determination::Determined,
        }
    }
}

/// Actions available within the review phase (ADR-040 decision three).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ReviewAction {
    Accept,
    Reject,
}

/// Actions available within the resolution phase (ADR-040 decision three).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum ResolutionAction {
    Resolve { column: String, value: String },
}

/// Top-level action recorded in `review_entry` (ADR-040 decision three).
///
/// `Takeover` is an inter-phase transition (review → resolution), not an
/// internal action of either phase. `Revert` is universal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum EntryAction {
    Review(ReviewAction),
    Resolution(ResolutionAction),
    Takeover,
    Revert,
}

/// Derived row state within the review phase (ADR-040 decision four).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Pending,
    Accepted,
    Rejected,
}

impl ReviewState {
    pub fn label(self) -> &'static str {
        match self {
            ReviewState::Pending => "pending",
            ReviewState::Accepted => "accepted",
            ReviewState::Rejected => "rejected",
        }
    }
}

/// Derived row state within the resolution phase (ADR-040 decision four).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionState {
    Pending,
    Resolved,
}

impl ResolutionState {
    pub fn label(self) -> &'static str {
        match self {
            ResolutionState::Pending => "pending",
            ResolutionState::Resolved => "resolved",
        }
    }
}

/// Unified row state derived from `_determination` + `review_entry`
/// (ADR-040 decision four).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum RowState {
    /// Review phase, awaiting reviewer action.
    ReviewPending,
    /// Review phase, accepted. Terminal.
    Accepted,
    /// Review phase, rejected. Eligible for resolution.
    Rejected,
    /// Resolution phase, awaiting reviewer value.
    ResolutionPending,
    /// Resolution phase, resolved. Terminal.
    Resolved,
}

impl RowState {
    pub fn label(self) -> &'static str {
        match self {
            RowState::ReviewPending => "pending",
            RowState::Accepted => "accepted",
            RowState::Rejected => "rejected",
            RowState::ResolutionPending => "resolution_pending",
            RowState::Resolved => "resolved",
        }
    }

    /// Whether this state is terminal (accepted or resolved).
    pub fn is_terminal(self) -> bool {
        matches!(self, RowState::Accepted | RowState::Resolved)
    }
}

/// Derives the current row state from determination and the last review entry
/// (ADR-040 decision four).
pub fn derive_row_state(
    determination: Determination,
    last_action: Option<&EntryAction>,
) -> RowState {
    match last_action {
        None => match determination {
            Determination::Determined => RowState::ReviewPending,
            Determination::Undetermined => RowState::ResolutionPending,
        },
        Some(EntryAction::Revert) => match determination {
            Determination::Determined => RowState::ReviewPending,
            Determination::Undetermined => RowState::ResolutionPending,
        },
        Some(EntryAction::Review(ReviewAction::Accept)) => RowState::Accepted,
        Some(EntryAction::Review(ReviewAction::Reject)) => RowState::Rejected,
        Some(EntryAction::Takeover) => RowState::ResolutionPending,
        Some(EntryAction::Resolution(ResolutionAction::Resolve { .. })) => RowState::Resolved,
    }
}

/// Row counts by derived state; present only when the transform requires review.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCounts {
    pub review_pending: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub resolution_pending: u64,
    pub resolved: u64,
}

/// One immutable, ordered row-level review action on a transform result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEntry {
    pub transform_id: String,
    pub sequence: u64,
    /// Content hash of the immutable result being reviewed.
    pub result_hash: String,
    pub row_id: String,
    pub action: EntryAction,
    pub actor: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One content-fixed input of a transform run: a tabular artifact referenced
/// through the shared [`DatasetRef`] contract, so an extraction batch, a project
/// file, a backup and a prior transform product are all the same shape of input
/// (ADR-016 decision six, ADR-038). `alias` names it in the SQL of an ad-hoc
/// transform; a declared DAG node uses the same entries in edge binding order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformInput {
    pub table: DatasetRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

/// Authority record of one transform run (ledger.db `transform_run` row). A
/// sibling aggregate of `DiffRecord`, not a subtype (ADR-014, ADR-016
/// decision one).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformRecord {
    pub transform_id: String,
    pub kind: TransformKind,
    /// DAG node id; declared transforms only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Task run that executed the node; declared transforms only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// Display name: the DAG node id for a declared transform, or the source
    /// TransformScript name for a one-off execution.
    pub name: String,
    /// Implementation source: the SQL or Python body that produced the result.
    pub implementation: String,
    /// Hash of the transform implementation (SQL or Python body).
    pub script_hash: String,
    /// Whether result rows require human review (ADR-016 decision three).
    pub requires_review: bool,
    /// Columns a reviewer may modify through Resolve (ADR-040 decision six).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewable_columns: Vec<String>,
    /// Content-fixed inputs in declaration order.
    pub inputs: Vec<TransformInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    /// Size of `result.parquet` in bytes; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    /// Semantic hash over the implementation, inputs and parameters; `None` on
    /// failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_hash: Option<String>,
    /// Content hash of `evidence.parquet`; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_hash: Option<String>,
    /// Present only when `requires_review` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_counts: Option<ReviewCounts>,
    pub status: TransformStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    pub initiated_by: Initiator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<RecordRef>,
    /// Row cap of an ad-hoc transform; declared transforms are uncapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
    pub started_at: String,
    pub finished_at: String,
}

/// One transform attempt as the workbench sees it: the persisted record plus the
/// human-readable failure detail that manifests do not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformAttempt {
    pub record: TransformRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
