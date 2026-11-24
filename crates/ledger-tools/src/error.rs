use serde::{Serialize, Serializer};

pub use ledger_connector::ErrorCode;

/// Builds a structured dataset failure; ingestion code never passes bare
/// strings around.
pub fn data_error(code: ErrorCode, message: impl Into<String>) -> ToolError {
    ToolError::Data {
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
    /// Structured dataset failure; `code` is a data error code from the
    /// ingestion contract, e.g. `DUPLICATE_KEY`.
    #[error("{message}")]
    Data {
        code: ErrorCode,
        message: String,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl ToolError {
    /// Stable code persisted in audit records and returned to the model.
    pub fn code(&self) -> &'static str {
        match self {
            ToolError::InvalidRequest(_) => "invalid_request",
            ToolError::UnknownTool(_) => "unknown_tool",
            ToolError::Denied(_) => "denied",
            ToolError::Unauthorized(_) => "unauthorized",
            ToolError::Timeout(_) => "timeout",
            ToolError::Unreachable(_) => "unreachable",
            ToolError::TooLarge(_) => "too_large",
            ToolError::Database(_) => "db_error",
            ToolError::Protocol(_) => "protocol_error",
            ToolError::Engine(_) => "engine_error",
            ToolError::Credential(_) => "unauthorized",
            ToolError::Data { code, .. } => code.as_str(),
            ToolError::Io(_) => "io_error",
            ToolError::Json(_) => "protocol_error",
        }
    }
}

impl Serialize for ToolError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<ledger_batch::BatchError> for ToolError {
    fn from(error: ledger_batch::BatchError) -> Self {
        match error {
            ledger_batch::BatchError::Data { code, message } => ToolError::Data { code, message },
            ledger_batch::BatchError::Io(error) => ToolError::Io(error),
        }
    }
}
