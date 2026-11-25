//! Structured command errors shared by the Tauri command layer.

use serde::Serialize;

/// Error returned to the interface.
///
/// The interface switches on `code` and may offer a retry when `retryable` is
/// set; `message` is the text shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl AppError {
    pub fn new(code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            retryable,
        }
    }

    /// Input the user can fix, such as a missing workspace selection.
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message, false)
    }

    /// A referenced record or resource does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message, false)
    }

    /// A broken internal invariant, such as a poisoned lock.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message, false)
    }
}

impl From<String> for AppError {
    fn from(message: String) -> Self {
        Self::new("command_failed", message, false)
    }
}

impl From<&str> for AppError {
    fn from(message: &str) -> Self {
        Self::from(message.to_string())
    }
}

impl From<ledger_tools::ToolError> for AppError {
    fn from(error: ledger_tools::ToolError) -> Self {
        Self::from(error.to_string())
    }
}

impl From<ledger_engine::EngineError> for AppError {
    fn from(error: ledger_engine::EngineError) -> Self {
        Self::from(error.to_string())
    }
}

pub type CommandResult<T> = Result<T, AppError>;
