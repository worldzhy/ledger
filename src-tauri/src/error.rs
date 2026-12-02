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

impl From<ledger_agent_runtime::EngineError> for AppError {
    fn from(error: ledger_agent_runtime::EngineError) -> Self {
        let code = match &error {
            ledger_agent_runtime::EngineError::RunNotFound(_) => ErrorCode::NotFound,
            ledger_agent_runtime::EngineError::InvalidWorkspace(_) => ErrorCode::InvalidRequest,
            ledger_agent_runtime::EngineError::InvalidRequest(_) => ErrorCode::InvalidRequest,
            _ => ErrorCode::Internal,
        };
        Self::new(code, error.to_string())
    }
}

impl From<ledger_settings::SettingsError> for AppError {
    fn from(error: ledger_settings::SettingsError) -> Self {
        AppError::from(ledger_workspace::DataError::from(error))
    }
}

impl From<ledger_connector_client::ConnectorClientError> for AppError {
    fn from(error: ledger_connector_client::ConnectorClientError) -> Self {
        AppError::from(ledger_workspace::DataError::from(error))
    }
}

impl From<ledger_parquet_catalog::CatalogError> for AppError {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        AppError::from(ledger_workspace::DataError::from(error))
    }
}

pub type CommandResult<T> = Result<T, AppError>;
