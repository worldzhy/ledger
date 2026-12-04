//! Failure of one data-plane attempt, expressed in the shared vocabulary.
//!
//! Query, diff and transform all persist a stable code in their record and keep
//! the human-readable detail in memory only. They use this type so the code
//! never degrades to a string on its way to disk.

use ledger_error_codes::ErrorCode;

use crate::error::WorkspaceError;

/// Failure detail of one attempt.
#[derive(Debug)]
pub(crate) struct AttemptFailure {
    pub(crate) code: ErrorCode,
    pub(crate) message: String,
}

impl AttemptFailure {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn from_error(error: WorkspaceError) -> Self {
        Self {
            code: error.error_code(),
            message: error.to_string(),
        }
    }

    pub(crate) fn from_worker(error: ledger_tabular_protocol::WorkerError) -> Self {
        Self {
            code: error.code,
            message: error.message,
        }
    }
}

impl From<ledger_parquet_catalog::CatalogError> for AttemptFailure {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        Self::from_error(WorkspaceError::from(error))
    }
}
