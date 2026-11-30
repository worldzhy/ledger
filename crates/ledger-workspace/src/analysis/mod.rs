//! Analysis result records produced by project-defined flows (ADR-016).
//!
//! A run that is part of a task declaring `analysis` writes its result and
//! evidence Parquet to project_dir-relative paths. After the run, the control
//! plane ingests those files into `.ledger/analyses/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).
//!
//! ADR-029 2026-12-01 revision: analysis records are now exploring-phase
//! `task_run` rows in ledger.db. The DB-access helpers live in
//! `ledger_parquet_catalog::analysis`; this module re-exports them and owns
//! the register / review / preview sub-flows.

mod preview;
mod register;
mod review;
mod validate;

#[cfg(test)]
mod tests;

pub use ledger_parquet_catalog::{
    analysis_dir as dir, list_analyses as list, list_analyses as list_blocking,
    load_analysis as load, load_analysis as load_blocking, prune_analyses, referenced_by_analysis,
    EVIDENCE_FILE, RESULT_FILE, RETAINED_ANALYSES_PER_PROJECT,
};
pub use preview::{preview, PREVIEW_ROWS};
pub use register::register_from_run;
pub use review::{review_entries, set_review_status, REVIEWS_FILE, REVIEW_ACTOR};
pub use validate::{params_from_spec, validate_spec, RunContext};

/// Failure detail of one analysis attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
pub(crate) use super::failure::AttemptFailure as AnalysisFailure;
