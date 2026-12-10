//! Dataset records shared by the control plane and the query plane
//! (ADR-011, ADR-013, ADR-014, ADR-015, ADR-016, ADR-019, ADR-020).
//!
//! The module is split by domain so a reader looking for deliver types
//! does not wade through extraction / transform definitions. The public
//! surface is unchanged: `data::types::*` re-exports everything.

pub use ledger_error_codes::ErrorCode;

mod cell_text;
mod connection;
mod dag;
mod deliver;
mod diff;
mod extraction;
mod logical;
mod refs;
mod transform;

pub use cell_text::cell_text;
pub use connection::{
    Catalog, Connection, ConnectionKind, ConnectionTransport, Resource, ResourceKind,
};
pub use dag::{
    ConnectorSource, DagState, ExecutionMode, ExtractNodeConfig, GraphEdge, GraphNode,
    GraphValidationError, InputPort, LoadNodeConfig, NodeOutput, OutputPort, TaskGraph,
    TransformNodeConfig, TransformSpec,
};
pub use deliver::{
    ActivityKind, DeliverColumnMap, DeliverPlan, DeliverReconciliation, DeliverRecord, RowImpact,
    WriteStrategy,
};
pub use diff::{
    ChangeKind, DiffAttempt, DiffCounts, DiffRecord, DiffStatus, SchemaDelta, SchemaDeltaEntry,
    CHANGE_TYPE_COLUMN,
};
pub use extraction::{
    BatchFile, DatasetRef, ExtractionBatchSummary, ExtractionRecord, ExtractionStatus,
    ExtractionWatermark,
};
pub use logical::{ColumnSchema, LogicalType, ScalarValue, WriteMode};
pub use refs::{Initiator, RecordKind, RecordRef};
pub use transform::{
    derive_row_state, Determination, EntryAction, ResolutionAction, ResolutionState, ReviewAction,
    ReviewCounts, ReviewEntry, ReviewState, RowState, ScriptLanguage, TransformAttempt,
    TransformInput, TransformKind, TransformRecord, TransformScript, TransformStatus,
    DETERMINATION_COLUMN, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};

#[cfg(test)]
mod tests;
