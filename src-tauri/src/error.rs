//! Structured command errors shared by the Tauri command layer.

use ledger_error_codes::ErrorCode;
use serde::Serialize;

/// Error returned to the interface.
///
/// `code` is the shared error vocabulary (ADR-018); `retryable` is derived from
/// it, so no layer can claim that a deterministic failure may be retried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
        }
    }

    /// Input the user can fix, such as a missing workspace selection.
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// A referenced record or resource does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    /// A broken internal invariant, such as a poisoned lock.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl From<String> for AppError {
    fn from(message: String) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

impl From<&str> for AppError {
    fn from(message: &str) -> Self {
        Self::from(message.to_string())
    }
}

impl From<ledger_agent_tools::ToolError> for AppError {
    fn from(error: ledger_agent_tools::ToolError) -> Self {
        Self::new(error.error_code(), error.to_string())
    }
}

impl From<ledger_workspace::DataError> for AppError {
    fn from(error: ledger_workspace::DataError) -> Self {
        Self::new(error.error_code(), error.to_string())
    }
}

impl From<ledger_app::Error> for AppError {
    fn from(error: ledger_app::Error) -> Self {
        Self::new(error.code(), error.message().to_string())
    }
}

impl From<ledger_agent_runtime::EngineError> for AppError {
    fn from(error: ledger_agent_runtime::EngineError) -> Self {
        AppError::from(ledger_app::Error::from(error))
    }
}

pub type CommandResult<T> = Result<T, AppError>;
