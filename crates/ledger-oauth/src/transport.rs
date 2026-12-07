//! RFC 6749 token-endpoint calls.
//!
//! We intentionally keep this layer thin: the Tauri bridge owns keychain
//! storage, deep-link state and the refresher task; this module only speaks
//! HTTP.

use reqwest::Response;
use serde::Deserialize;

use crate::append_url_path;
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
    #[allow(dead_code)]
    token_type: Option<String>,
    // OIDC id_token（ADR-039）：仅当授予 scope 含 openid 时由 provider 返回。
    #[serde(default)]
    id_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireErrorResponse {
    error: Option<String>,
    error_description: Option<String>,
}

async fn decode_token_response(response: Response) -> OAuthResult<WireTokenResponse> {
    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;
    if status.is_success() {
        return serde_json::from_slice(&body)
            .map_err(|err| OAuthError::InvalidResponse(err.to_string()));
    }

    let error: WireErrorResponse = serde_json::from_slice(&body)
        .map_err(|err| OAuthError::InvalidResponse(err.to_string()))?;
    match error.error {
        Some(code) => Err(OAuthError::TokenExchange {
            error: code,
            description: error.error_description.unwrap_or_default(),
        }),
        None => Err(OAuthError::InvalidResponse(format!(
            "malformed token error on {status}: missing error"
        ))),
    }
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
    let url = append_url_path(&config.base_url, "/oauth/token");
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
        .timeout(crate::HTTP_TIMEOUT)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let token = decode_token_response(response).await?;
    let refresh_token = token
        .refresh_token
        .ok_or_else(|| OAuthError::InvalidResponse("missing refresh_token".into()))?;
    Ok(TokenSet::from_wire(
        token.access_token,
        refresh_token,
        token.scope,
        token.id_token,
        token.expires_in,
    ))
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
    let url = append_url_path(&config.base_url, "/oauth/token");
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token_value),
        ("client_id", config.client_id.as_str()),
    ];
    let response = http
        .post(url)
        .form(&form)
        .timeout(crate::HTTP_TIMEOUT)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    let token = decode_token_response(response).await?;
    let refresh_token = token
        .refresh_token
        .unwrap_or_else(|| refresh_token_value.into());
    Ok(TokenSet::from_wire(
        token.access_token,
        refresh_token,
        token.scope,
        token.id_token,
        token.expires_in,
    ))
}

/// RFC 7009 public-client revoke: invalidates the refresh token on the provider side.
pub async fn revoke(
    http: &reqwest::Client,
    config: &AuthConfig,
    refresh_token_value: &str,
) -> OAuthResult<()> {
    let url = append_url_path(&config.base_url, "/oauth/revoke");
    let form = [
        ("token", refresh_token_value),
        ("token_type_hint", "refresh_token"),
        ("client_id", config.client_id.as_str()),
    ];
    let response = http
        .post(url)
        .form(&form)
        .timeout(crate::HTTP_TIMEOUT)
        .send()
        .await
        .map_err(|err| OAuthError::Network(err.to_string()))?;
    if !response.status().is_success() {
        // RFC 7009 says the endpoint always returns 200; anything else is a
        // transport-level failure we surface to the caller.
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(OAuthError::Network(format!(
            "revoke returned {status}: {text}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{body_string, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn config(server: &MockServer) -> AuthConfig {
        AuthConfig {
            base_url: server.uri(),
            client_id: "ledger".into(),
            redirect_uri: "ledger://oauth/callback".into(),
            scope: "openid".into(),
        }
    }

    #[tokio::test]
    async fn exchange_code_uses_standard_form_and_raw_json() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string(
                "grant_type=authorization_code&code=code-1&redirect_uri=ledger%3A%2F%2Foauth%2Fcallback&client_id=ledger&code_verifier=verifier-1",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "access-1",
                "refresh_token": "refresh-1",
                "token_type": "Bearer",
                "expires_in": 600,
                "scope": "openid",
                "id_token": "id-1"
            })))
            .mount(&server)
            .await;

        let token = exchange_code(
            &reqwest::Client::new(),
            &config(&server),
            "code-1",
            "verifier-1",
        )
        .await
        .expect("exchange");
        assert_eq!(token.access_token, "access-1");
        assert_eq!(token.refresh_token, "refresh-1");
        assert_eq!(token.id_token.as_deref(), Some("id-1"));
        assert_eq!(token.scope, "openid");
    }

    #[tokio::test]
    async fn refresh_token_uses_standard_form_and_rotates() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string(
                "grant_type=refresh_token&refresh_token=refresh-1&client_id=ledger",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "access-2",
                "refresh_token": "refresh-2",
                "token_type": "Bearer",
                "expires_in": 600,
                "scope": "openid",
                "id_token": "id-2"
            })))
            .mount(&server)
            .await;

        let token = refresh_token(&reqwest::Client::new(), &config(&server), "refresh-1")
            .await
            .expect("refresh");
        assert_eq!(token.access_token, "access-2");
        assert_eq!(token.refresh_token, "refresh-2");
        assert_eq!(token.id_token.as_deref(), Some("id-2"));
    }

    #[tokio::test]
    async fn token_endpoint_reads_standard_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "invalid_grant",
                "error_description": "code expired"
            })))
            .mount(&server)
            .await;

        let error = refresh_token(&reqwest::Client::new(), &config(&server), "expired")
            .await
            .expect_err("must reject");
        assert!(matches!(
            error,
            OAuthError::TokenExchange { error, description }
                if error == "invalid_grant" && description == "code expired"
        ));
    }

    #[tokio::test]
    async fn token_endpoint_rejects_legacy_envelope() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "error": null,
                "data": {
                    "accessToken": "legacy-access",
                    "refreshToken": "legacy-refresh"
                }
            })))
            .mount(&server)
            .await;

        let error = refresh_token(&reqwest::Client::new(), &config(&server), "legacy-refresh")
            .await
            .expect_err("legacy envelope must fail closed");
        assert!(matches!(error, OAuthError::InvalidResponse(_)));
    }

    #[tokio::test]
    async fn revoke_uses_public_client_form_without_bearer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .and(body_string(
                "token=refresh-1&token_type_hint=refresh_token&client_id=ledger",
            ))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        revoke(&reqwest::Client::new(), &config(&server), "refresh-1")
            .await
            .expect("revoke");
        let requests = server.received_requests().await.expect("requests");
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].headers.contains_key("authorization"));
        assert_eq!(
            requests[0]
                .headers
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("application/x-www-form-urlencoded")
        );
    }
}
