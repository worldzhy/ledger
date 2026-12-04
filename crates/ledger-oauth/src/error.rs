//! Error vocabulary for the OAuth client primitives.
//!
//! These are deliberately provider-agnostic variants. The Tauri bridge maps
//! them into the shared `AppError` / `ErrorCode` vocabulary; this crate does
//! not depend on `ledger-error-codes` so it stays reusable by any future
//! consumer.

use thiserror::Error;

pub type OAuthResult<T> = Result<T, OAuthError>;

#[derive(Debug, Error)]
pub enum OAuthError {
    /// The redirect URI could not be parsed into query parameters, or the
    /// expected `code` / `state` fields are missing.
    #[error("invalid callback url: {0}")]
    InvalidCallback(String),

    /// The `state` returned by the provider does not match the one we issued.
    /// Treat as a cross-process hijack attempt; never exchange the code.
    #[error("state mismatch: expected {expected}, got {actual}")]
    StateMismatch { expected: String, actual: String },

    /// The provider rejected the token exchange. `error` is the RFC 6749
    /// `error` field when present.
    #[error("token exchange failed: {error} ({description})")]
    TokenExchange { error: String, description: String },

    /// The HTTP transport failed before a response arrived.
    #[error("network: {0}")]
    Network(String),

    /// The response body could not be decoded into the expected shape.
    #[error("invalid response: {0}")]
    InvalidResponse(String),

    /// The authorization code is missing, expired or already used.
    #[error("authorization code rejected: {0}")]
    CodeRejected(String),

    /// id_token 验签或 claims（iss/aud/exp/nonce）校验失败（ADR-039）。
    /// 身份不可信，调用方必须 fail-closed：不得据此认定用户身份。
    #[error("invalid id_token: {0}")]
    InvalidIdToken(String),
}
