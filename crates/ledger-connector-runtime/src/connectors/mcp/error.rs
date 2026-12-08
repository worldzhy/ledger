use ledger_connector_protocol::{ConnectorError, ErrorCode};

pub(super) fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}
