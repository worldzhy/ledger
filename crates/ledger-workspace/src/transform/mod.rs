//! Transform result records produced by project-defined transforms (ADR-016).
//!
//! A run that is part of a task declaring a transform writes its result and
//! evidence Parquet to project_dir-relative paths. After the run, the control
//! plane ingests those files into `.ledger/transforms/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).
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
    load_transform as load_blocking, prune_transforms, referenced_by_transform,
    transform_dir as dir, EVIDENCE_FILE, RESULT_FILE, RETAINED_TRANSFORMS_PER_PROJECT,
};
pub use preview::{preview, PREVIEW_ROWS};
pub use register::{register_adhoc, register_transform, RegisterTransform};
pub use review::{apply_entry_action, review_entries, reviewed_subset, REVIEWS_FILE, REVIEW_ACTOR};

/// Failure detail of one transform attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
pub(crate) use super::failure::AttemptFailure as TransformFailure;
