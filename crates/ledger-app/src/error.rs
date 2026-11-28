//! Failure type of the application service layer.

use std::fmt;

use ledger_agent_runtime::EngineError;
use ledger_error_codes::ErrorCode;

/// Failure surfaced by the application service layer.
///
/// The code is the shared error vocabulary (ADR-018); retryability is derived
/// from it by the IPC layer, so the service never invents a second judgment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: ErrorCode,
    message: String,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Input the user can fix, such as a missing workspace selection.
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// A referenced record or resource does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    /// A broken internal invariant, such as a failed blocking task.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<EngineError> for Error {
    fn from(error: EngineError) -> Self {
        let code = match error {
            EngineError::RunNotFound(_) => ErrorCode::NotFound,
            EngineError::InvalidWorkspace(_) => ErrorCode::InvalidRequest,
            _ => ErrorCode::Internal,
        };
        Self::new(code, error.to_string())
    }
}
