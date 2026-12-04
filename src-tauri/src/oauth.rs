//! Nightwatch OAuth bridge (Tauri command layer).
//!
//! This module owns the Tauri-facing surface of ledger's OAuth login:
//! - Generating PKCE + state and opening the system browser.
//! - Receiving the deep-link callback, exchanging the code, and persisting
//!   the resulting token set in the OS keychain.
//! - Reporting the current auth status so the frontend can gate the app.
//! - Revoking the refresh token and clearing the keychain on logout.
//!
//! It deliberately contains no OAuth protocol logic beyond what
//! `ledger-oauth` already provides; all RFC 6749 / RFC 7636 primitives are
//! delegated there.

use ledger_oauth::{
    build_authorize_url, exchange_code, parse_callback, refresh_token, revoke, AuthConfig,
    OAuthError, PkcePair, TokenSet,
};
use ledger_settings::credentials::{CredentialStore, KeychainStore};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::{AppError, CommandResult};
use crate::AppState;

/// Deep-link scheme registered in `tauri.conf.json` + macOS Info.plist.
pub const DEEP_LINK_SCHEME: &str = "ledger";
/// Path component of the registered redirect URI.
pub const REDIRECT_PATH: &str = "oauth/callback";

/// Event name emitted to the frontend when the OS hands us a deep-link URL.
/// The frontend listens for this and routes the code/state into
/// [`oauth_handle_callback`].
pub const EVENT_DEEP_LINK: &str = "oauth://deep-link";

/// Event name emitted when the background refresher fails and the app must
/// force the user back to the login page.
pub const EVENT_AUTH_EXPIRED: &str = "oauth://auth-expired";

/// Keychain references. Stable across releases — changing these orphans
/// previously stored tokens.
const KEYCHAIN_ACCESS_TOKEN: &str = "oauth-access-token";
const KEYCHAIN_REFRESH_TOKEN: &str = "oauth-refresh-token";
const KEYCHAIN_SCOPE: &str = "oauth-scope";
const KEYCHAIN_EXPIRES_AT: &str = "oauth-expires-at-ms";
const KEYCHAIN_ACCOUNT_ID: &str = "oauth-account-id";

/// The pending authorize flow held in memory (never persisted).
///
/// Cleared as soon as `oauth_handle_callback` consumes it, or when a new
/// `oauth_start_login` overwrites it. This is the anti-hijack barrier: an
/// incoming deep link with a `state` we never issued is rejected.
#[derive(Debug, Clone)]
pub struct PendingAuth {
    pub state: String,
    pub verifier: String,
}

/// In-process mirror of "a token set is stored".
///
/// Every guarded command asks this instead of reading the OS keychain: a
/// keychain read is a syscall with user-visible latency, and the IPC path may
/// be crossed on every preview. The value is seeded from the keychain at
/// startup and updated by the login, logout and refresh paths.
#[derive(Debug, Default)]
pub struct Session {
    logged_in: AtomicBool,
}

impl Session {
    pub fn is_logged_in(&self) -> bool {
        self.logged_in.load(Ordering::Relaxed)
    }

    pub fn set_logged_in(&self, logged_in: bool) {
        self.logged_in.store(logged_in, Ordering::Relaxed);
    }

    /// Re-reads the keychain, mirrors it and returns the observed state.
    pub fn sync_from_keychain(&self) -> bool {
        let stored = !KeychainStore::new()
            .get(KEYCHAIN_ACCESS_TOKEN)
            .unwrap_or_default()
            .is_empty();
        self.set_logged_in(stored);
        stored
    }
}

/// Snapshot returned to the frontend on every status probe.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AuthSnapshot {
    pub logged_in: bool,
    /// Present only when `logged_in` is true.
    pub account_id: Option<String>,
    /// Present only when `logged_in` is true.
    pub scope: Option<String>,
    /// True when the access token is already past expiry and a refresh has
    /// to run before the next request.
    pub access_expired: bool,
}

/// Result of `oauth_start_login`: the URL the frontend should open in the
/// system browser, plus the state we will expect back on the callback.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct StartLoginResult {
    pub authorize_url: String,
    pub state: String,
}

/// Code constants for the nightwatch OAuth provider (per the environment
/// variable core principle: these do not follow baseline changes, so they
/// are not env vars).
///
/// Switching between local dev and production nw is a code change, not a
/// configuration drift.
const NW_BASE_URL: &str = "http://localhost:3000";
const NW_CLIENT_ID: &str = "ledger";
const NW_SCOPE: &str = "account.read";
/// Path answering with the authenticated account. The access token is signed
/// with a symmetric secret, so the client cannot verify it without also being
/// able to forge one; verification therefore asks the signer.
const NW_ACCOUNT_PATH: &str = "account/me";

fn auth_config() -> AuthConfig {
    AuthConfig {
        base_url: NW_BASE_URL.to_string(),
        client_id: NW_CLIENT_ID.to_string(),
        redirect_uri: format!("{DEEP_LINK_SCHEME}://{REDIRECT_PATH}"),
        scope: NW_SCOPE.to_string(),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_start_login(state: State<'_, AppState>) -> CommandResult<StartLoginResult> {
    let pkce = PkcePair::generate();
    let state_value = ledger_oauth::generate_state();
    let config = auth_config();
    let url = build_authorize_url(
        &config.base_url,
        &config.client_id,
        &config.redirect_uri,
        &config.scope,
        &pkce,
        &state_value,
    );

    // Stash the verifier + state in memory. The deep-link handler must be
    // able to retrieve both — this is what makes a forged callback useless.
    let pending = PendingAuth {
        state: state_value.clone(),
        verifier: pkce.verifier,
    };
    *state
        .pending_oauth
        .lock()
        .map_err(|_| AppError::internal("pending oauth lock poisoned"))? = Some(pending);

    Ok(StartLoginResult {
        authorize_url: url,
        state: state_value,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_handle_callback(
    state: State<'_, AppState>,
    deep_link_url: String,
) -> CommandResult<AuthSnapshot> {
    // 1. Parse the deep link and require the registered callback endpoint.
    let config = auth_config();
    let (code, incoming_state) =
        parse_callback(&deep_link_url, &config.redirect_uri).map_err(map_oauth_error)?;

    // 2. State must match the pending in-memory flow.
    let pending = {
        let mut guard = state
            .pending_oauth
            .lock()
            .map_err(|_| AppError::internal("pending oauth lock poisoned"))?;
        guard.take().ok_or_else(|| {
            AppError::invalid_input(
                "no pending login flow; start a login before opening the callback",
            )
        })?
    };
    if pending.state != incoming_state {
        return Err(AppError::invalid_input(
            "oauth state mismatch; refusing to exchange code",
        ));
    }

    // 3. Exchange the code.
    let token_set = exchange_code(&state.http, &config, &code, &pending.verifier)
        .await
        .map_err(map_oauth_error)?;

    // 4. Ask the provider who owns this token. A 2xx answer is proof that the
    //    token was signed by nw; the client never holds the signing secret, so
    //    it must not decode the payload and call that identity verified.
    let account_id = verify_access_token(&state.http, &config, &token_set.access_token).await?;

    // 5. Persist to keychain.
    persist_token_set(&token_set).map_err(AppError::internal)?;
    persist_account_id(&account_id);
    state.session.set_logged_in(true);

    Ok(AuthSnapshot {
        logged_in: true,
        account_id: Some(account_id),
        scope: Some(token_set.scope.clone()),
        access_expired: false,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_get_status(state: State<'_, AppState>) -> CommandResult<AuthSnapshot> {
    let store = KeychainStore::new();
    let access = store.get(KEYCHAIN_ACCESS_TOKEN).unwrap_or_default();
    // The keychain is the source of truth for the UI probe; mirror it into the
    // per-command gate so both always agree.
    state.session.set_logged_in(!access.is_empty());
    if access.is_empty() {
        return Ok(AuthSnapshot {
            logged_in: false,
            account_id: None,
            scope: None,
            access_expired: false,
        });
    }
    let scope = store.get(KEYCHAIN_SCOPE).unwrap_or_default();
    let account_id = read_account_id();
    let expires_at_ms = store.get(KEYCHAIN_EXPIRES_AT).unwrap_or_default();
    let access_expired = expires_at_ms
        .parse::<u64>()
        .ok()
        .and_then(|millis| {
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(millis))
        })
        .map(|expires_at| std::time::SystemTime::now() >= expires_at)
        .unwrap_or(true);
    Ok(AuthSnapshot {
        logged_in: true,
        account_id,
        scope: if scope.is_empty() { None } else { Some(scope) },
        access_expired,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_logout(app: AppHandle, state: State<'_, AppState>) -> CommandResult<()> {
    let store = KeychainStore::new();
    let access = store.get(KEYCHAIN_ACCESS_TOKEN).unwrap_or_default();
    let refresh = store.get(KEYCHAIN_REFRESH_TOKEN).unwrap_or_default();
    if !access.is_empty() && !refresh.is_empty() {
        let config = auth_config();
        // Best-effort revoke: a network failure here must not block the local
        // cleanup, otherwise a flaky network leaves the user unable to log
        // back in. We log and continue.
        if let Err(error) = revoke(&state.http, &config, &access, &refresh).await {
            tracing::warn!(
                ?error,
                "oauth revoke failed during logout; continuing with local cleanup"
            );
        }
    }
    clear_token_store();
    state.session.set_logged_in(false);
    let _ = app.emit(EVENT_AUTH_EXPIRED, "logout");
    Ok(())
}

/// Closes the per-command gate after a cleared token store.
///
/// The refresher runs on a background task with only an `AppHandle`, so it
/// reaches the shared session through managed state.
fn deny_session(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.session.set_logged_in(false);
    }
}

/// Writes the token set to the keychain.
fn persist_token_set(token_set: &TokenSet) -> Result<(), String> {
    let store = KeychainStore::new();
    store
        .set(KEYCHAIN_ACCESS_TOKEN, &token_set.access_token)
        .map_err(|error| error.to_string())?;
    store
        .set(KEYCHAIN_REFRESH_TOKEN, &token_set.refresh_token)
        .map_err(|error| error.to_string())?;
    store
        .set(KEYCHAIN_SCOPE, &token_set.scope)
        .map_err(|error| error.to_string())?;
    let expires_ms = token_set
        .expires_at
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_string());
    store
        .set(KEYCHAIN_EXPIRES_AT, &expires_ms)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Resolves the account behind an access token by asking the provider.
///
/// `GET /account/me` sits behind the provider's JWT strategy, so a successful
/// answer proves the signature was minted by nw. This is the only way the
/// identity becomes trusted: the token is signed with a symmetric secret, and
/// a client able to check it would also be able to forge it.
async fn verify_access_token(
    http: &reqwest::Client,
    config: &AuthConfig,
    access_token: &str,
) -> Result<String, AppError> {
    let url = account_url(&config.base_url);
    let response = http
        .get(&url)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| {
            AppError::new(
                ledger_error_codes::ErrorCode::Unreachable,
                format!("account verification failed: {error}"),
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(AppError::new(
            ledger_error_codes::ErrorCode::Unauthorized,
            format!("the account endpoint rejected the token (HTTP {status})"),
        ));
    }
    let body: serde_json::Value = response.json().await.map_err(|error| {
        AppError::new(
            ledger_error_codes::ErrorCode::Unreachable,
            format!("account verification returned unreadable JSON: {error}"),
        )
    })?;
    account_id_from_me(&body).ok_or_else(|| {
        AppError::new(
            ledger_error_codes::ErrorCode::Unauthorized,
            String::from("account verification returned no user id"),
        )
    })
}

fn account_url(base_url: &str) -> String {
    format!("{}/{NW_ACCOUNT_PATH}", base_url.trim_end_matches('/'))
}

/// `GET /account/me` answers `{id, email, ...}`; `id` is the account key.
fn account_id_from_me(body: &serde_json::Value) -> Option<String> {
    let id = body.get("id")?.as_str()?.trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

fn persist_account_id(account_id: &str) {
    let _ = KeychainStore::new().set(KEYCHAIN_ACCOUNT_ID, account_id);
}

fn clear_token_store() {
    let store = KeychainStore::new();
    for reference in [
        KEYCHAIN_ACCESS_TOKEN,
        KEYCHAIN_REFRESH_TOKEN,
        KEYCHAIN_SCOPE,
        KEYCHAIN_EXPIRES_AT,
        KEYCHAIN_ACCOUNT_ID,
    ] {
        let _ = store.delete(reference);
    }
}

fn read_account_id() -> Option<String> {
    let store = KeychainStore::new();
    let value = store.get(KEYCHAIN_ACCOUNT_ID).unwrap_or_default();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Maps a provider-agnostic `OAuthError` into the shared `AppError`
/// vocabulary. Keeps the wire error code readable for the frontend without
/// introducing new `ErrorCode` variants (per the no-new-enum decision).
fn map_oauth_error(error: OAuthError) -> AppError {
    match error {
        OAuthError::StateMismatch { .. } => {
            AppError::new(ledger_error_codes::ErrorCode::Denied, error.to_string())
        }
        OAuthError::CodeRejected(_) | OAuthError::TokenExchange { .. } => AppError::new(
            ledger_error_codes::ErrorCode::Unauthorized,
            error.to_string(),
        ),
        OAuthError::InvalidCallback(_) | OAuthError::InvalidResponse(_) => {
            AppError::invalid_input(error.to_string())
        }
        OAuthError::Network(_) => AppError::new(
            ledger_error_codes::ErrorCode::Unreachable,
            error.to_string(),
        ),
    }
}

/// Background refresher: wakes up every 30s, checks the stored token, and
/// silently refreshes when it is within 2 minutes of expiry. On refresh
/// failure it emits [`EVENT_AUTH_EXPIRED`] and stops, forcing the user to
/// log back in.
pub fn spawn_refresher(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let store = KeychainStore::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let refresh_value = store.get(KEYCHAIN_REFRESH_TOKEN).unwrap_or_default();
            if refresh_value.is_empty() {
                continue;
            }
            let expires_ms = store.get(KEYCHAIN_EXPIRES_AT).unwrap_or_default();
            let Some(expires_at) = expires_ms.parse::<u64>().ok().and_then(|millis| {
                std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(millis))
            }) else {
                continue;
            };
            let threshold = expires_at
                .checked_sub(std::time::Duration::from_secs(120))
                .unwrap_or(expires_at);
            if std::time::SystemTime::now() < threshold {
                continue;
            }
            let config = auth_config();
            let http = reqwest::Client::builder()
                .user_agent("ledger/0.1")
                .build()
                .expect("refresher http client");
            match refresh_token(&http, &config, &refresh_value).await {
                Ok(new_set) => {
                    if let Err(error) = persist_token_set(&new_set) {
                        tracing::warn!(%error, "oauth refresher failed to persist new token");
                        clear_token_store();
                        deny_session(&app);
                        let _ = app.emit(EVENT_AUTH_EXPIRED, "persist-failed");
                        return;
                    }
                    // The identity is display-only and the token was minted by
                    // nw, so a transient verification failure must not sign the
                    // user out; only a successful answer replaces the stored id.
                    match verify_access_token(&http, &config, &new_set.access_token).await {
                        Ok(account_id) => persist_account_id(&account_id),
                        Err(error) => tracing::warn!(
                            "account verification failed during refresh: {}",
                            error.message
                        ),
                    }
                }
                Err(error) => {
                    tracing::warn!(?error, "oauth refresh failed; forcing re-login");
                    clear_token_store();
                    deny_session(&app);
                    let _ = app.emit(EVENT_AUTH_EXPIRED, "refresh-failed");
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn config_for(base_url: String) -> AuthConfig {
        AuthConfig {
            base_url,
            client_id: String::from(NW_CLIENT_ID),
            redirect_uri: String::from("ledger://oauth/callback"),
            scope: String::from(NW_SCOPE),
        }
    }

    /// Serves one canned HTTP response and returns the base URL to call.
    fn serve_once(status: &'static str, body: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });
        base
    }

    #[test]
    fn verification_accepts_the_identity_the_provider_returns() {
        let base = serve_once("200 OK", r#"{"id":"user-1","email":"a@b.c"}"#);
        let client = reqwest::Client::new();
        let account = tauri::async_runtime::block_on(verify_access_token(
            &client,
            &config_for(base),
            "access-token",
        ))
        .expect("verified");
        assert_eq!(account, "user-1");
    }

    #[test]
    fn verification_rejects_a_token_the_provider_refuses() {
        let base = serve_once("401 Unauthorized", "{}");
        let client = reqwest::Client::new();
        let error = tauri::async_runtime::block_on(verify_access_token(
            &client,
            &config_for(base),
            "forged",
        ))
        .expect_err("a token the provider refuses must not become an identity");
        assert_eq!(error.code, ledger_error_codes::ErrorCode::Unauthorized);
    }

    #[test]
    fn account_url_tolerates_a_trailing_slash() {
        assert_eq!(
            account_url("http://localhost:3000/"),
            "http://localhost:3000/account/me"
        );
    }

    #[test]
    fn the_me_response_needs_a_non_empty_id() {
        assert_eq!(
            account_id_from_me(&serde_json::json!({"id": " user-1 "})),
            Some(String::from("user-1"))
        );
        assert_eq!(account_id_from_me(&serde_json::json!({"id": "  "})), None);
        assert_eq!(
            account_id_from_me(&serde_json::json!({"email": "a@b.c"})),
            None
        );
    }
}
