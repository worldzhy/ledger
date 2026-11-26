//! Analysis result records produced by project-defined flows (ADR-016).
//!
//! A run that is part of a task declaring `analysis` writes its result and
//! evidence Parquet to workspace-relative paths. After the run, the control
//! plane ingests those files into `.ledger/analyses/<id>/` and persists an
//! authority manifest. The container never writes into `.ledger` directly
//! (it is mounted read-only, see `ledger-engine::execute`).

mod preview;
mod register;
mod review;
mod store;
mod validate;

#[cfg(test)]
mod tests;

use crate::error::ErrorCode;

pub use preview::{preview, PREVIEW_ROWS};
pub use register::register_from_run;
pub use review::{review_entries, set_review_status, REVIEWS_FILE, REVIEW_ACTOR};
pub use store::{
    dir, list, load, prune_analyses, referenced_by_analysis, ANALYSES_DIR, EVIDENCE_FILE,
    MANIFEST_FILE, RESULT_FILE, RETAINED_ANALYSES_PER_PROJECT,
};
pub use validate::{params_from_spec, validate_spec, RunContext};

/// Failure detail of one analysis attempt. The stable code is persisted in the
/// manifest; the message stays in memory for the workbench (ADR-016).
struct AnalysisFailure {
    code: ErrorCode,
    message: String,
}

impl AnalysisFailure {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
