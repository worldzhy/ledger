//! OAuth 2.0 Authorization Code + PKCE client primitives.
//!
//! This crate is provider-agnostic: it knows nothing about nightwatch as an
//! identity provider. The Tauri bridge layer in `src-tauri/src/oauth.rs` is
//! the only place that wires these primitives to concrete nw endpoints,
//! keychain storage and deep-link handling.
//!
//! Scope:
//! - `PkcePair`: RFC 7636 S256 verifier/challenge generation.
//! - `build_authorize_url`: query-string assembly for the `/oauth/authorize`
//!   entry point.
//! - `parse_callback`: extracts `code` and `state` from a `ledger://` deep
//!   link URL.
//! - `TokenSet`: access + refresh tokens with expiry awareness.
//! - `exchange_code`, `refresh_token`, `revoke`: thin HTTP calls against the
//!   RFC 6749 token endpoint.
//!
//! Out of scope:
//! - Reading or writing the OS keychain (see `ledger-settings::credentials`).
//! - Tauri commands, event names, deep-link registration.
//! - Any nightwatch-specific endpoint path beyond what RFC 6749 mandates.

mod error;
mod oidc;
mod pkce;
mod token;
mod transport;

pub use error::{OAuthError, OAuthResult};
pub use oidc::OidcVerifier;
pub use pkce::{build_authorize_url, generate_nonce, generate_state, parse_callback, PkcePair};
pub use token::{AuthConfig, TokenSet};
pub use transport::{exchange_code, refresh_token, revoke};

#[cfg(test)]
mod tests;
