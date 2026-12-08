//! Stable error vocabulary shared by the control plane, the connector host and
//! the query worker (implementation spec §5, §9).
//!
//! A code names a failure on the wire and in records, so its spelling is a
//! compatibility boundary; messages are not. `ErrorCode` is the only definition:
//! consumers no longer pass bare strings around.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Failure code understood by every process of the ingestion pipeline.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// The request envelope or its payload is malformed.
    InvalidRequest,
    /// The request names a protocol version this build does not speak.
    VersionUnsupported,
    /// No connector implementation is registered for the connection kind.
    ConnectorUnavailable,
    ResourceNotFound,
    /// No record, task, transform or connection carries the requested id.
    NotFound,
    /// The caller may not perform this action.
    Denied,
    /// No tool is registered under the requested name.
    UnknownTool,
    SchemaMismatch,
    WriteConflict,
    /// Another request holds the same connection or resource.
    ReadBusy,
    DuplicateKey,
    NullKey,
    KeyMismatch,
    MissingKeyColumn,
    TypeMismatch,
    TypeOutOfRange,
    UnsupportedType,
    UnsupportedFormat,
    InputChanged,
    WriteModeMismatch,
    ReservedColumn,
    /// The source holds more rows than the request's cap; no partial batch is
    /// committed.
    TooLarge,
    /// A command exited non-zero.
    CommandFailed,
    Timeout,
    /// A deliver exceeded its budget after target mutation may have begun.
    /// The caller must reconcile the target before deciding whether to retry.
    DeliverOutcomeUnknown,
    Unauthorized,
    Unreachable,
    Cancelled,
    Internal,
}

impl ErrorCode {
    /// Every code, in declaration order; used by round-trip tests.
    pub const ALL: [ErrorCode; 29] = [
        ErrorCode::InvalidRequest,
        ErrorCode::VersionUnsupported,
        ErrorCode::ConnectorUnavailable,
        ErrorCode::ResourceNotFound,
        ErrorCode::NotFound,
        ErrorCode::Denied,
        ErrorCode::UnknownTool,
        ErrorCode::SchemaMismatch,
        ErrorCode::WriteConflict,
        ErrorCode::ReadBusy,
        ErrorCode::DuplicateKey,
        ErrorCode::NullKey,
        ErrorCode::KeyMismatch,
        ErrorCode::MissingKeyColumn,
        ErrorCode::TypeMismatch,
        ErrorCode::TypeOutOfRange,
        ErrorCode::UnsupportedType,
        ErrorCode::UnsupportedFormat,
        ErrorCode::InputChanged,
        ErrorCode::WriteModeMismatch,
        ErrorCode::ReservedColumn,
        ErrorCode::TooLarge,
        ErrorCode::CommandFailed,
        ErrorCode::Timeout,
        ErrorCode::DeliverOutcomeUnknown,
        ErrorCode::Unauthorized,
        ErrorCode::Unreachable,
        ErrorCode::Cancelled,
        ErrorCode::Internal,
    ];

    /// Wire and record spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidRequest => "INVALID_REQUEST",
            ErrorCode::VersionUnsupported => "VERSION_UNSUPPORTED",
            ErrorCode::ConnectorUnavailable => "CONNECTOR_UNAVAILABLE",
            ErrorCode::ResourceNotFound => "RESOURCE_NOT_FOUND",
            ErrorCode::NotFound => "NOT_FOUND",
            ErrorCode::Denied => "DENIED",
            ErrorCode::UnknownTool => "UNKNOWN_TOOL",
            ErrorCode::SchemaMismatch => "SCHEMA_MISMATCH",
            ErrorCode::WriteConflict => "WRITE_CONFLICT",
            ErrorCode::ReadBusy => "READ_BUSY",
            ErrorCode::DuplicateKey => "DUPLICATE_KEY",
            ErrorCode::NullKey => "NULL_KEY",
            ErrorCode::KeyMismatch => "KEY_MISMATCH",
            ErrorCode::MissingKeyColumn => "MISSING_KEY_COLUMN",
            ErrorCode::TypeMismatch => "TYPE_MISMATCH",
            ErrorCode::TypeOutOfRange => "TYPE_OUT_OF_RANGE",
            ErrorCode::UnsupportedType => "UNSUPPORTED_TYPE",
            ErrorCode::UnsupportedFormat => "UNSUPPORTED_FORMAT",
            ErrorCode::InputChanged => "INPUT_CHANGED",
            ErrorCode::WriteModeMismatch => "WRITE_MODE_MISMATCH",
            ErrorCode::ReservedColumn => "RESERVED_COLUMN",
            ErrorCode::TooLarge => "TOO_LARGE",
            ErrorCode::CommandFailed => "COMMAND_FAILED",
            ErrorCode::Timeout => "TIMEOUT",
            ErrorCode::DeliverOutcomeUnknown => "DELIVER_OUTCOME_UNKNOWN",
            ErrorCode::Unauthorized => "UNAUTHORIZED",
            ErrorCode::Unreachable => "UNREACHABLE",
            ErrorCode::Cancelled => "CANCELLED",
            ErrorCode::Internal => "INTERNAL",
        }
    }

    /// Whether repeating the same request may succeed without changing it.
    ///
    /// Only transient conditions qualify; retrying a deterministic failure would
    /// hide the cause.
    pub const fn retryable(self) -> bool {
        matches!(
            self,
            ErrorCode::ReadBusy | ErrorCode::Timeout | ErrorCode::Unreachable
        )
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ErrorCode {
    type Err = UnknownErrorCode;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        ErrorCode::ALL
            .into_iter()
            .find(|code| code.as_str() == value)
            .ok_or_else(|| UnknownErrorCode(value.to_string()))
    }
}

/// A spelling that is not part of the contract.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown error code `{0}`")]
pub struct UnknownErrorCode(String);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_round_trips_through_its_spelling() {
        for code in ErrorCode::ALL {
            assert_eq!(code.as_str().parse::<ErrorCode>(), Ok(code));
            assert_eq!(code.to_string(), code.as_str());
        }
    }

    #[test]
    fn serde_uses_the_wire_spelling() {
        for code in ErrorCode::ALL {
            assert_eq!(
                serde_json::to_value(code).expect("serialized"),
                serde_json::json!(code.as_str()),
                "`{code:?}` serializes as something other than its spelling"
            );
            assert_eq!(
                serde_json::from_value::<ErrorCode>(serde_json::json!(code.as_str()))
                    .expect("parsed"),
                code
            );
        }
        assert!(serde_json::from_value::<ErrorCode>(serde_json::json!("NOPE")).is_err());
    }

    #[test]
    fn spellings_are_unique_and_complete() {
        let mut seen = std::collections::BTreeSet::new();
        for code in ErrorCode::ALL {
            assert!(
                seen.insert(code.as_str()),
                "`{}` is listed twice",
                code.as_str()
            );
        }
        assert_eq!(seen.len(), ErrorCode::ALL.len());
    }

    #[test]
    fn retryability_is_transient_only() {
        assert!(ErrorCode::ReadBusy.retryable());
        assert!(ErrorCode::Timeout.retryable());
        assert!(!ErrorCode::DeliverOutcomeUnknown.retryable());
        assert!(ErrorCode::Unreachable.retryable());
        assert!(!ErrorCode::SchemaMismatch.retryable());
        assert!(!ErrorCode::InvalidRequest.retryable());
        assert!(!ErrorCode::ConnectorUnavailable.retryable());
    }
}
