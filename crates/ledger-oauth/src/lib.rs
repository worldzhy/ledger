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

use url::Url;

/// Upper bound for OAuth HTTP requests, including token exchange, refresh and revoke.
pub const HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Appends a provider-relative path to a base URL, preserving any path prefix
/// the base already carries (for example an issuer mounted under `/api`).
///
/// `Url::set_path` would overwrite the base path and drop such a prefix, so
/// every provider URL in this crate is assembled through this helper instead.
pub(crate) fn append_url_path(base: &str, relative: &str) -> Url {
    let mut url = Url::parse(base).unwrap_or_else(|_| Url::parse("http://localhost").unwrap());
    let base_path = url.path().trim_end_matches('/');
    let rel = relative.trim_start_matches('/');
    url.set_path(&format!("{base_path}/{rel}"));
    url
}

pub use error::{OAuthError, OAuthResult};
pub use oidc::{OidcVerifier, UserInfo};
pub use pkce::{build_authorize_url, generate_nonce, generate_state, parse_callback, PkcePair};
pub use token::{AuthConfig, TokenSet};
pub use transport::{exchange_code, refresh_token, revoke};

#[cfg(test)]
mod tests;
