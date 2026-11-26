//! Structured command errors shared by the Tauri command layer.

use ledger_codes::ErrorCode;
use serde::ser::{Serialize, SerializeStruct, Serializer};

/// Error returned to the interface.
///
/// `code` is the shared error vocabulary (ADR-018); `retryable` is derived from
/// it, so no layer can claim that a deterministic failure may be retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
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

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("AppError", 3)?;
        state.serialize_field("code", self.code.as_str())?;
        state.serialize_field("message", &self.message)?;
        state.serialize_field("retryable", &self.code.retryable())?;
        state.end()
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

impl From<ledger_tools::ToolError> for AppError {
    fn from(error: ledger_tools::ToolError) -> Self {
        Self::new(error.error_code(), error.to_string())
    }
}

impl From<ledger_data::DataError> for AppError {
    fn from(error: ledger_data::DataError) -> Self {
        Self::new(error.error_code(), error.to_string())
    }
}

impl From<ledger_app::Error> for AppError {
    fn from(error: ledger_app::Error) -> Self {
        Self::new(error.code(), error.message().to_string())
    }
}

impl From<ledger_engine::EngineError> for AppError {
    fn from(error: ledger_engine::EngineError) -> Self {
        AppError::from(ledger_app::Error::from(error))
    }
}

pub type CommandResult<T> = Result<T, AppError>;
