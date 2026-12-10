use serde::{Serialize, Serializer};

pub use ledger_error_codes::ErrorCode;

/// Builds a structured data-plane failure; ingestion code never passes bare
/// strings around.
pub fn workspace_error(code: ErrorCode, message: impl Into<String>) -> WorkspaceError {
    WorkspaceError::Coded {
        code,
        message: message.into(),
    }
}

/// Failure of the data plane: project_dir storage, extraction, query, diff and
/// context assembly.
///
/// The data plane does not know about approvals, audit or the conversation
/// runtime. `ledger-agent-tools` maps this error into its own `WorkspaceError` at the
/// boundary, so every variant must already speak the shared vocabulary.
///
/// Messages must stay safe to show to the user and to the model: no DSNs, no
/// API keys, no host stack traces.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("permission denied: {0}")]
    Denied(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("credential error: {0}")]
    Credential(String),
    #[error("too large: {0}")]
    TooLarge(String),
    /// Failure that already carries a structured code.
    #[error("{message}")]
    Coded { code: ErrorCode, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

impl WorkspaceError {
    /// Failure code persisted in records and returned to callers.
    pub fn error_code(&self) -> ErrorCode {
        match self {
            WorkspaceError::InvalidRequest(_) => ErrorCode::InvalidRequest,
            WorkspaceError::Denied(_) => ErrorCode::Denied,
            WorkspaceError::Unauthorized(_) | WorkspaceError::Credential(_) => {
                ErrorCode::Unauthorized
            }
            WorkspaceError::TooLarge(_) => ErrorCode::TooLarge,
            WorkspaceError::Coded { code, .. } => *code,
            WorkspaceError::Io(_) | WorkspaceError::Json(_) => ErrorCode::Internal,
        }
    }
}

impl Serialize for WorkspaceError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<ledger_db::DbError> for WorkspaceError {
    fn from(error: ledger_db::DbError) -> Self {
        match error {
            ledger_db::DbError::NotFound(message) => {
                workspace_error(ErrorCode::ResourceNotFound, message)
            }
            ledger_db::DbError::Conflict(message) => {
                workspace_error(ErrorCode::WriteConflict, message)
            }
            ledger_db::DbError::Other(message) => WorkspaceError::InvalidRequest(message),
            other => workspace_error(ErrorCode::Internal, other.to_string()),
        }
    }
}

impl From<ledger_parquet_io::ParquetIoError> for WorkspaceError {
    fn from(error: ledger_parquet_io::ParquetIoError) -> Self {
        match error {
            ledger_parquet_io::ParquetIoError::Data { code, message } => {
                WorkspaceError::Coded { code, message }
            }
            ledger_parquet_io::ParquetIoError::Io(error) => WorkspaceError::Io(error),
        }
    }
}

impl From<ledger_parquet_catalog::CatalogError> for WorkspaceError {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        match error {
            ledger_parquet_catalog::CatalogError::InvalidId(message) => {
                workspace_error(ErrorCode::InvalidRequest, format!("invalid id: {message}"))
            }
            ledger_parquet_catalog::CatalogError::NotFound => {
                workspace_error(ErrorCode::ResourceNotFound, "not found")
            }
            ledger_parquet_catalog::CatalogError::Conflict(message) => {
                workspace_error(ErrorCode::WriteConflict, message)
            }
            ledger_parquet_catalog::CatalogError::InputChanged(message) => {
                workspace_error(ErrorCode::InputChanged, message)
            }
            ledger_parquet_catalog::CatalogError::Io(error) => WorkspaceError::Io(error),
            ledger_parquet_catalog::CatalogError::Json(error) => WorkspaceError::Json(error),
        }
    }
}

impl From<ledger_settings::SettingsError> for WorkspaceError {
    fn from(error: ledger_settings::SettingsError) -> Self {
        match error {
            ledger_settings::SettingsError::InvalidRequest(message) => {
                WorkspaceError::InvalidRequest(message)
            }
            ledger_settings::SettingsError::Unauthorized(message) => {
                WorkspaceError::Unauthorized(message)
            }
            ledger_settings::SettingsError::Credential(message) => {
                WorkspaceError::Credential(message)
            }
            ledger_settings::SettingsError::Database(error) => {
                workspace_error(ErrorCode::Internal, error.to_string())
            }
            ledger_settings::SettingsError::Io(error) => WorkspaceError::Io(error),
            ledger_settings::SettingsError::Json(error) => WorkspaceError::Json(error),
        }
    }
}

impl From<ledger_connector_client::ConnectorClientError> for WorkspaceError {
    fn from(error: ledger_connector_client::ConnectorClientError) -> Self {
        match error {
            ledger_connector_client::ConnectorClientError::InvalidRequest(message) => {
                WorkspaceError::InvalidRequest(message)
            }
            ledger_connector_client::ConnectorClientError::Unauthorized(message) => {
                WorkspaceError::Unauthorized(message)
            }
            ledger_connector_client::ConnectorClientError::Unreachable(message) => {
                workspace_error(ErrorCode::Unreachable, message)
            }
            ledger_connector_client::ConnectorClientError::Timeout(message) => {
                workspace_error(ErrorCode::Timeout, message)
            }
            ledger_connector_client::ConnectorClientError::ConnectorUnavailable(message) => {
                workspace_error(ErrorCode::ConnectorUnavailable, message)
            }
            ledger_connector_client::ConnectorClientError::VersionUnsupported(message) => {
                workspace_error(ErrorCode::VersionUnsupported, message)
            }
            ledger_connector_client::ConnectorClientError::Coded { code, message } => {
                workspace_error(code, message)
            }
            ledger_connector_client::ConnectorClientError::Io(error) => WorkspaceError::Io(error),
            ledger_connector_client::ConnectorClientError::Json(error) => {
                WorkspaceError::Json(error)
            }
        }
    }
}
