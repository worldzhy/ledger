//! RFC 6749 token-endpoint calls.
//!
//! We intentionally keep this layer thin: the Tauri bridge owns keychain
//! storage, deep-link state and the refresher task; this module only speaks
//! HTTP.

use serde::Deserialize;
use url::Url;

use crate::error::{OAuthError, OAuthResult};
use crate::token::{AuthConfig, TokenSet};

/// The nw backend wraps every response in a unified envelope:
/// `{"code":0, "error":null, "data":{...}}`. Token endpoints are no exception.
#[derive(Debug, Deserialize)]
#[allow(dead_code)] // `code` is envelope metadata; we match on `data`/`error` directly.
struct Envelope<T> {
    code: Option<i32>,
    error: Option<WireErrorResponse>,
    data: Option<T>,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case, dead_code)] // camelCase matches the nw backend's wire JSON.
struct WireTokenResponse {
    accessToken: String,
    refreshToken: Option<String>,
    #[serde(default)]
    expiresIn: u64,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    tokenType: Option<String>,
    // OIDC id_token（ADR-039）：仅当授予 scope 含 openid 时由 provider 返回。
    #[serde(default)]
    idToken: Option<String>,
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
    // The nw token endpoint expects camelCase body fields (NestJS DTO),
    // not the RFC 6749 snake_case wire names. ValidationPipe strips
    // unknown fields, so snake_case would 400.
    let form = [
        ("grantType", "authorization_code"),
        ("code", code),
        ("redirectUri", config.redirect_uri.as_str()),
        ("clientId", config.client_id.as_str()),
        ("codeVerifier", code_verifier),
    ];
    let response = http
        .post(url)
        .form(&form)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let status = response.status();
    let envelope: Envelope<WireTokenResponse> = response
        .json()
        .await
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;

    // 2xx with data → success; 4xx/5xx with error envelope → failure.
    // The unified envelope always nests the payload under `data` and the
    // error under `error`; a 2xx with neither is malformed.
    if let Some(token) = envelope.data {
        let refresh_token = token
            .refreshToken
            .ok_or_else(|| OAuthError::InvalidResponse("missing refreshToken".into()))?;
        return Ok(TokenSet::from_wire(
            token.accessToken,
            refresh_token,
            token.scope,
            token.idToken,
            token.expiresIn,
        ));
    }
    if let Some(err) = envelope.error {
        return Err(OAuthError::TokenExchange {
            error: err.error.unwrap_or_else(|| "invalid_grant".into()),
            description: err.error_description.unwrap_or_default(),
        });
    }
    Err(OAuthError::InvalidResponse(format!(
        "malformed token response on {}: missing both data and error",
        status
    )))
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
    // Same camelCase contract as exchange_code.
    let form = [
        ("grantType", "refresh_token"),
        ("refreshToken", refresh_token_value),
        ("clientId", config.client_id.as_str()),
    ];
    let response = http
        .post(url)
        .form(&form)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let status = response.status();
    let envelope: Envelope<WireTokenResponse> = response
        .json()
        .await
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;
    if let Some(token) = envelope.data {
        let refresh_token = token
            .refreshToken
            .unwrap_or_else(|| refresh_token_value.into());
        return Ok(TokenSet::from_wire(
            token.accessToken,
            refresh_token,
            token.scope,
            token.idToken,
            token.expiresIn,
        ));
    }
    if let Some(err) = envelope.error {
        return Err(OAuthError::TokenExchange {
            error: err.error.unwrap_or_else(|| "invalid_grant".into()),
            description: err.error_description.unwrap_or_default(),
        });
    }
    Err(OAuthError::InvalidResponse(format!(
        "malformed refresh response on {}: missing both data and error",
        status
    )))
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
            "tokenTypeHint": "refresh_token",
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
