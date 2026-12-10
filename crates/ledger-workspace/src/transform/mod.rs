//! Transform result records produced by project-defined transforms (ADR-016).
//!
//! A transform writes result and evidence Parquet into `.ledger/parquet/tmp/`.
//! Registration prepares reviewable rows in staging, commits immutable blobs at
//! `.ledger/parquet/<hash>.parquet`, and persists their hashes in ledger.db.
//!
//! ADR-029: transform records are `transform_run` rows in ledger.db, one row
//! per execution — an ad-hoc SQL pass or a declared DAG node. The DB-access
//! helpers live in `ledger_parquet_catalog::transform`; this module re-exports
//! them and owns the register / review / preview sub-flows.

mod preview;
mod register;
mod review;
mod validate;

#[cfg(test)]
mod tests;

pub use ledger_parquet_catalog::{
    list_transforms as list, list_transforms_by_kind, load_transform as load,
    load_transform as load_blocking, prune_transforms, referenced_by_transform, RESULT_FILE,
    RETAINED_TRANSFORMS_PER_PROJECT,
};
pub use preview::{preview, PREVIEW_ROWS};
pub use register::{register_adhoc, register_transform, RegisterTransform};
pub use review::{apply_entry_action, review_entries, reviewed_subset, REVIEW_ACTOR};

/// Failure detail of one transform attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
pub(crate) use super::failure::AttemptFailure as TransformFailure;
