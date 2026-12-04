//! Token set and shared OAuth configuration.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Configuration needed for every OAuth HTTP call.
///
/// The base URL, client id and redirect URI are code constants for ledger
/// (per the "environment variable core principle" hard rule: values that do
/// not follow baseline changes are constants, not env vars).
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Provider origin, e.g. `https://nw.example.com`.
    pub base_url: String,
    /// Public client id registered with the provider.
    pub client_id: String,
    /// Deep-link redirect URI, e.g. `ledger://oauth/callback`.
    pub redirect_uri: String,
    /// Requested scope, e.g. `account.read`.
    pub scope: String,
}

/// A successful token response.
///
/// `issued_at` is captured locally when we receive the response; we do not
/// trust the provider's clock. `expires_in` from the wire (seconds) is
/// folded into `expires_at`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: String,
    pub scope: String,
    /// OIDC id_token（ADR-039）。仅当授予 scope 含 `openid` 时由 provider 返回；
    /// 身份唯一来源是验签后的 `sub`，因此必须保留原始 JWT 供验签。
    pub id_token: Option<String>,
    /// Wall-clock time at which the access token stops being accepted.
    pub expires_at: SystemTime,
}

impl TokenSet {
    /// Builds a new token set from a raw wire response.
    pub fn from_wire(
        access_token: String,
        refresh_token: String,
        scope: String,
        id_token: Option<String>,
        expires_in_secs: u64,
    ) -> Self {
        let issued_at = SystemTime::now();
        let expires_at = issued_at + Duration::from_secs(expires_in_secs);
        Self {
            access_token,
            refresh_token,
            scope,
            id_token,
            expires_at,
        }
    }

    /// True when the access token expires within `within` from now.
    ///
    /// The refresher uses this to trigger a silent refresh before the token
    /// goes stale (e.g. `within = 120s`).
    pub fn expires_within(&self, within: Duration) -> bool {
        match self.expires_at.checked_sub(within) {
            Some(threshold) => SystemTime::now() >= threshold,
            None => true, // clock skew / overflow: treat as already expired
        }
    }

    /// True once the access token is past its expiry.
    pub fn is_expired(&self) -> bool {
        SystemTime::now() >= self.expires_at
    }
}
