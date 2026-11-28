use serde::{Serialize, Serializer};

pub use ledger_error_codes::ErrorCode;

/// Builds a structured data-plane failure; ingestion code never passes bare
/// strings around.
pub fn data_error(code: ErrorCode, message: impl Into<String>) -> DataError {
    DataError::Coded {
        code,
        message: message.into(),
    }
}

/// Failure of the data plane: project_dir storage, extraction, query, diff and
/// context assembly.
///
/// The data plane does not know about approvals, audit or the conversation
/// runtime. `ledger-agent-tools` maps this error into its own `DataError` at the
/// boundary, so every variant must already speak the shared vocabulary.
///
/// Messages must stay safe to show to the user and to the model: no DSNs, no
/// API keys, no host stack traces.
#[derive(Debug, thiserror::Error)]
pub enum DataError {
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

impl DataError {
    /// Failure code persisted in records and returned to callers.
    pub fn error_code(&self) -> ErrorCode {
        match self {
            DataError::InvalidRequest(_) => ErrorCode::InvalidRequest,
            DataError::Denied(_) => ErrorCode::Denied,
            DataError::Unauthorized(_) | DataError::Credential(_) => ErrorCode::Unauthorized,
            DataError::TooLarge(_) => ErrorCode::TooLarge,
            DataError::Coded { code, .. } => *code,
            DataError::Io(_) | DataError::Json(_) => ErrorCode::Internal,
        }
    }
}

impl Serialize for DataError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<ledger_parquet_io::BatchError> for DataError {
    fn from(error: ledger_parquet_io::BatchError) -> Self {
        match error {
            ledger_parquet_io::BatchError::Data { code, message } => {
                DataError::Coded { code, message }
            }
            ledger_parquet_io::BatchError::Io(error) => DataError::Io(error),
        }
    }
}

impl From<ledger_parquet_catalog::CatalogError> for DataError {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        match error {
            ledger_parquet_catalog::CatalogError::InvalidId(message) => {
                data_error(ErrorCode::InvalidRequest, format!("invalid id: {message}"))
            }
            ledger_parquet_catalog::CatalogError::NotFound => {
                data_error(ErrorCode::ResourceNotFound, "not found")
            }
            ledger_parquet_catalog::CatalogError::Conflict(message) => {
                data_error(ErrorCode::WriteConflict, message)
            }
            ledger_parquet_catalog::CatalogError::InputChanged(message) => {
                data_error(ErrorCode::InputChanged, message)
            }
            ledger_parquet_catalog::CatalogError::Io(error) => DataError::Io(error),
            ledger_parquet_catalog::CatalogError::Json(error) => DataError::Json(error),
        }
    }
}

impl From<ledger_settings::SettingsError> for DataError {
    fn from(error: ledger_settings::SettingsError) -> Self {
        match error {
            ledger_settings::SettingsError::InvalidRequest(message) => {
                DataError::InvalidRequest(message)
            }
            ledger_settings::SettingsError::Unauthorized(message) => {
                DataError::Unauthorized(message)
            }
            ledger_settings::SettingsError::Credential(message) => DataError::Credential(message),
            ledger_settings::SettingsError::Io(error) => DataError::Io(error),
            ledger_settings::SettingsError::Json(error) => DataError::Json(error),
        }
    }
}

impl From<ledger_connector_client::ConnectorClientError> for DataError {
    fn from(error: ledger_connector_client::ConnectorClientError) -> Self {
        match error {
            ledger_connector_client::ConnectorClientError::InvalidRequest(message) => {
                DataError::InvalidRequest(message)
            }
            ledger_connector_client::ConnectorClientError::Unauthorized(message) => {
                DataError::Unauthorized(message)
            }
            ledger_connector_client::ConnectorClientError::Unreachable(message) => {
                data_error(ErrorCode::Unreachable, message)
            }
            ledger_connector_client::ConnectorClientError::Timeout(message) => {
                data_error(ErrorCode::Timeout, message)
            }
            ledger_connector_client::ConnectorClientError::ConnectorUnavailable(message) => {
                data_error(ErrorCode::ConnectorUnavailable, message)
            }
            ledger_connector_client::ConnectorClientError::VersionUnsupported(message) => {
                data_error(ErrorCode::VersionUnsupported, message)
            }
            ledger_connector_client::ConnectorClientError::Coded { code, message } => {
                data_error(code, message)
            }
            ledger_connector_client::ConnectorClientError::Io(error) => DataError::Io(error),
            ledger_connector_client::ConnectorClientError::Json(error) => DataError::Json(error),
        }
    }
}
