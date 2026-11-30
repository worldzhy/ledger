//! RFC 6749 token-endpoint calls.
//!
//! We intentionally keep this layer thin: the Tauri bridge owns keychain
//! storage, deep-link state and the refresher task; this module only speaks
//! HTTP.

use serde::Deserialize;
use url::Url;

use crate::error::{OAuthError, OAuthResult};
use crate::token::{AuthConfig, TokenSet};

#[derive(Debug, Deserialize)]
struct WireTokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    token_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireErrorResponse {
    error: Option<String>,
    error_description: Option<String>,
}

/// Exchanges an authorization code for an access/refresh token pair.
///
/// `code_verifier` is the original PKCE verifier held in memory by the
/// consumer.
pub async fn exchange_code(
    http: &reqwest::Client,
    config: &AuthConfig,
    code: &str,
    code_verifier: &str,
) -> OAuthResult<TokenSet> {
    let url = join_token_url(&config.base_url);
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", config.redirect_uri.as_str()),
        ("client_id", config.client_id.as_str()),
        ("code_verifier", code_verifier),
    ];
    let response = http
        .post(url)
        .form(&form)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let status = response.status();
    let body: WireTokenResponseOrError = response
        .json()
        .await
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;
    match body {
        WireTokenResponseOrError::Token(token) => {
            let refresh_token = token
                .refresh_token
                .ok_or_else(|| OAuthError::InvalidResponse("missing refresh_token".into()))?;
            Ok(TokenSet::from_wire(
                token.access_token,
                refresh_token,
                token.scope,
                token.expires_in,
            ))
        }
        WireTokenResponseOrError::Error(err) => {
            if status.is_client_error() || status.is_server_error() {
                Err(OAuthError::TokenExchange {
                    error: err.error.unwrap_or_else(|| "invalid_grant".into()),
                    description: err.error_description.unwrap_or_default(),
                })
            } else {
                // 2xx with an error envelope — treat as a malformed response.
                Err(OAuthError::InvalidResponse(format!(
                    "unexpected error envelope on {}: {:?}",
                    status, err
                )))
            }
        }
    }
}

/// Asks the provider to issue a fresh access token using the refresh token.
///
/// Returns a new `TokenSet`. The refresh token is rotated on the wire
/// (per ADR-034 / ADR-040), so callers must replace the stored one.
pub async fn refresh_token(
    http: &reqwest::Client,
    config: &AuthConfig,
    refresh_token_value: &str,
) -> OAuthResult<TokenSet> {
    let url = join_token_url(&config.base_url);
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token_value),
        ("client_id", config.client_id.as_str()),
    ];
    let response = http
        .post(url)
        .form(&form)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let status = response.status();
    let body: WireTokenResponseOrError = response
        .json()
        .await
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;
    match body {
        WireTokenResponseOrError::Token(token) => {
            let refresh_token = token.refresh_token.unwrap_or_else(|| refresh_token_value.into());
            Ok(TokenSet::from_wire(
                token.access_token,
                refresh_token,
                token.scope,
                token.expires_in,
            ))
        }
        WireTokenResponseOrError::Error(err) => Err(OAuthError::TokenExchange {
            error: err.error.unwrap_or_else(|| "invalid_grant".into()),
            description: err.error_description.unwrap_or_default(),
        }),
    }
}

/// RFC 7009 revoke: invalidates the refresh token on the provider side.
///
/// The access token is required for bearer auth on the nw endpoint.
pub async fn revoke(
    http: &reqwest::Client,
    config: &AuthConfig,
    access_token: &str,
    refresh_token_value: &str,
) -> OAuthResult<()> {
    let url = join_revoke_url(&config.base_url);
    let response = http
        .post(url)
        .bearer_auth(access_token)
        .json(&serde_json::json!({
            "token": refresh_token_value,
            "token_type_hint": "refresh_token",
        }))
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    if !response.status().is_success() {
        // RFC 7009 says the endpoint always returns 200; anything else is a
        // transport-level failure we surface to the caller.
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(OAuthError::Network(format!(
            "revive returned {status}: {text}"
        )));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WireTokenResponseOrError {
    Token(WireTokenResponse),
    Error(WireErrorResponse),
}

fn join_token_url(base: &str) -> String {
    join_path(base, "/oauth/token")
}

fn join_revoke_url(base: &str) -> String {
    join_path(base, "/oauth/revoke")
}

fn join_path(base: &str, path: &str) -> String {
    let mut url = Url::parse(base).unwrap_or_else(|_| Url::parse("http://localhost").unwrap());
    url.set_path(path);
    url.into()
}
