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
const KEYCHAIN_ACCESS_TOKEN: &str = "nw-oauth-access-token";
const KEYCHAIN_REFRESH_TOKEN: &str = "nw-oauth-refresh-token";
const KEYCHAIN_SCOPE: &str = "nw-oauth-scope";
const KEYCHAIN_EXPIRES_AT: &str = "nw-oauth-expires-at-ms";
const KEYCHAIN_ACCOUNT_ID: &str = "nw-oauth-account-id";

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
    app: AppHandle,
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

    // 4. Persist to keychain.
    persist_token_set(&token_set).map_err(AppError::internal)?;
    state.session.set_logged_in(true);

    // 5. Emit a "ready" event so the frontend can transition.
    let _ = app.emit(EVENT_DEEP_LINK, "done");

    Ok(AuthSnapshot {
        logged_in: true,
        account_id: read_account_id(),
        scope: Some(token_set.scope.clone()),
        access_expired: false,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_status(state: State<'_, AppState>) -> CommandResult<AuthSnapshot> {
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

    // The access token is a JWT whose payload carries `userId` (verified
    // against the nw wire format: {"userId": "...", "sid": ...}). Storing
    // it lets the account card render the identity without a network call.
    // A parse failure is non-fatal: the snapshot simply shows "—".
    if let Some(user_id) = user_id_from_access_token(&token_set.access_token) {
        let _ = store.set(KEYCHAIN_ACCOUNT_ID, &user_id);
    }
    Ok(())
}

/// Extracts the `userId` claim from a JWT's middle segment (base64url JSON).
fn user_id_from_access_token(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64url_decode(payload)?;
    let json: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    json.get("userId")?.as_str().map(|value| value.to_string())
}

/// Minimal base64url decode (no padding, `-`/`_` alphabet) without pulling
/// in a base64 crate.
fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut lookup = [255u8; 256];
    for (index, &byte) in ALPHABET.iter().enumerate() {
        lookup[byte as usize] = index as u8;
    }
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut accumulator = 0u32;
    let mut bits = 0;
    for byte in input.bytes() {
        let value = *lookup.get(byte as usize)? as u32;
        if value == 255 {
            return None;
        }
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    Some(output)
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
