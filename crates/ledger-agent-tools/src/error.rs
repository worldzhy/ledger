use serde::{Serialize, Serializer};

pub use ledger_error_codes::ErrorCode;

/// Builds a structured dataset failure; ingestion code never passes bare
/// strings around.
pub fn workspace_error(code: ErrorCode, message: impl Into<String>) -> ToolError {
    ToolError::Coded {
        code,
        message: message.into(),
    }
}

/// Failure of one host-side tool or of the conversation runtime.
///
/// Messages must stay safe to show to the user and to the model: no DSNs, no
/// API keys, no host stack traces.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("unknown tool `{0}`")]
    UnknownTool(String),
    #[error("permission denied: {0}")]
    Denied(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("target unreachable: {0}")]
    Unreachable(String),
    #[error("too large: {0}")]
    TooLarge(String),
    #[error("database error: {0}")]
    Database(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("engine error: {0}")]
    Engine(String),
    #[error("credential error: {0}")]
    Credential(String),
    /// Failure that already speaks the shared vocabulary; any layer that gets
    /// a structured code from below forwards it here instead of inventing a
    /// variant.
    #[error("{message}")]
    Coded { code: ErrorCode, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl ToolError {
    /// Failure code persisted in audit records and returned to the model.
    ///
    /// Every tool failure speaks the shared vocabulary; retryability follows
    /// from [`ErrorCode::retryable`], never from this error's variant.
    pub fn error_code(&self) -> ErrorCode {
        match self {
            ToolError::InvalidRequest(_) => ErrorCode::InvalidRequest,
            ToolError::UnknownTool(_) => ErrorCode::UnknownTool,
            ToolError::Denied(_) => ErrorCode::Denied,
            ToolError::Unauthorized(_) => ErrorCode::Unauthorized,
            ToolError::Timeout(_) => ErrorCode::Timeout,
            ToolError::Unreachable(_) => ErrorCode::Unreachable,
            ToolError::TooLarge(_) => ErrorCode::TooLarge,
            ToolError::Database(_) => ErrorCode::Internal,
            ToolError::Protocol(_) => ErrorCode::Internal,
            ToolError::Engine(_) => ErrorCode::Internal,
            ToolError::Credential(_) => ErrorCode::Unauthorized,
            ToolError::Coded { code, .. } => *code,
            ToolError::Io(_) => ErrorCode::Internal,
            ToolError::Json(_) => ErrorCode::Internal,
        }
    }
}

impl Serialize for ToolError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<ledger_parquet_io::ParquetIoError> for ToolError {
    fn from(error: ledger_parquet_io::ParquetIoError) -> Self {
        match error {
            ledger_parquet_io::ParquetIoError::Data { code, message } => {
                ToolError::Coded { code, message }
            }
            ledger_parquet_io::ParquetIoError::Io(error) => ToolError::Io(error),
        }
    }
}

/// Data-plane failures enter the tool layer as coded errors; the code and the
/// user-facing message are already in the shared vocabulary.
impl From<ledger_workspace::WorkspaceError> for ToolError {
    fn from(error: ledger_workspace::WorkspaceError) -> Self {
        ToolError::Coded {
            code: error.error_code(),
            message: error.to_string(),
        }
    }
}

impl From<ledger_parquet_catalog::CatalogError> for ToolError {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        ToolError::from(ledger_workspace::WorkspaceError::from(error))
    }
}

impl From<ledger_settings::SettingsError> for ToolError {
    fn from(error: ledger_settings::SettingsError) -> Self {
        match error {
            ledger_settings::SettingsError::InvalidRequest(message) => {
                ToolError::InvalidRequest(message)
            }
            ledger_settings::SettingsError::Unauthorized(message) => {
                ToolError::Unauthorized(message)
            }
            ledger_settings::SettingsError::Credential(message) => ToolError::Credential(message),
            ledger_settings::SettingsError::Database(error) => {
                ToolError::Database(error.to_string())
            }
            ledger_settings::SettingsError::Io(error) => ToolError::Io(error),
            ledger_settings::SettingsError::Json(error) => ToolError::Json(error),
        }
    }
}

impl From<ledger_connector_client::ConnectorClientError> for ToolError {
    fn from(error: ledger_connector_client::ConnectorClientError) -> Self {
        ToolError::from(ledger_workspace::WorkspaceError::from(error))
    }
}

impl From<ledger_agent_context::ContextError> for ToolError {
    fn from(error: ledger_agent_context::ContextError) -> Self {
        match error {
            ledger_agent_context::ContextError::InvalidRequest(message) => {
                ToolError::InvalidRequest(message)
            }
            ledger_agent_context::ContextError::TooLarge(message) => ToolError::TooLarge(message),
            ledger_agent_context::ContextError::Io(error) => ToolError::Io(error),
            ledger_agent_context::ContextError::Json(error) => ToolError::Json(error),
        }
    }
}
