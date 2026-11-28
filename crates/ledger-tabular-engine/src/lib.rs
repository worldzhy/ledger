//! Query-plane worker. The control plane spawns this binary and sends one
//! JSON request on stdin; the worker writes one JSON response on stdout.
//!
//! The worker owns record-level diff execution and tabular previews, and never
//! receives credentials (ADR-012, ADR-013 decision six).

pub mod convert;
pub mod diff;
pub mod preview;
pub mod sql;

pub use diff::{run, DiffFailure};

use ledger_error_codes::ErrorCode;
use ledger_tabular_protocol::WorkerError;

pub(crate) fn failure(code: ErrorCode, message: impl Into<String>) -> WorkerError {
    WorkerError {
        code,
        message: message.into(),
    }
}
