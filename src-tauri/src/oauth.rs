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
    build_authorize_url, exchange_code, generate_nonce, parse_callback, refresh_token, revoke,
    AuthConfig, OAuthError, OidcVerifier, PkcePair, TokenSet, UserInfo,
};
use ledger_settings::credentials::{CredentialStore, KeychainStore};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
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
const KEYCHAIN_NAME: &str = "oauth-name";
const KEYCHAIN_EMAIL: &str = "oauth-email";

/// The pending authorize flow held in memory (never persisted).
///
/// Cleared as soon as `oauth_handle_callback` consumes it, or when a new
/// `oauth_start_login` overwrites it. This is the anti-hijack barrier: an
/// incoming deep link with a `state` we never issued is rejected.
#[derive(Debug, Clone)]
pub struct PendingAuth {
    pub state: String,
    pub verifier: String,
    /// OIDC nonce：回调时比对 id_token 的 nonce claim（ADR-039）。
    pub nonce: String,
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
    /// Present when the provider returned a profile name.
    pub name: Option<String>,
    /// Present when the provider returned an email address.
    pub email: Option<String>,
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
// This is the OIDC issuer: on staging the backend is mounted under `/api`,
// so the issuer (and every OAuth/OIDC endpoint) carries that path prefix.
const NW_BASE_URL: &str = "https://staging.nw.inceptionpad.com/api";
const NW_CLIENT_ID: &str = "7dfSnGWb1VexrmR2xKk.zjg_1PUiVwn_D9lC.kN7imVuo8fI";
// ADR-039 阶段 3：请求 openid scope 以获得 id_token；身份改由验签 id_token 确立。
const NW_SCOPE: &str = "openid";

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
    let nonce = generate_nonce();
    let config = auth_config();
    let url = build_authorize_url(
        &config.base_url,
        &config.client_id,
        &config.redirect_uri,
        &config.scope,
        &pkce,
        &state_value,
        &nonce,
    );

    // Stash the verifier + state + nonce in memory. The deep-link handler must
    // be able to retrieve all three — this is what makes a forged callback and
    // a replayed id_token useless.
    let pending = PendingAuth {
        state: state_value.clone(),
        verifier: pkce.verifier,
        nonce,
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

fn take_pending_auth(
    pending: &mut Option<PendingAuth>,
    incoming_state: &str,
) -> CommandResult<PendingAuth> {
    match pending.as_ref() {
        None => Err(AppError::invalid_input(
            "no pending login flow; start a login before opening the callback",
        )),
        Some(pending_auth) if pending_auth.state.as_str() != incoming_state => Err(
            AppError::invalid_input("oauth state mismatch; refusing to exchange code"),
        ),
        Some(_) => Ok(pending.take().expect("pending flow checked above")),
    }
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

    // 2. Consume the pending flow only after state matches. The lock is released
    // before any network await.
    let pending = {
        let mut guard = state
            .pending_oauth
            .lock()
            .map_err(|_| AppError::internal("pending oauth lock poisoned"))?;
        take_pending_auth(&mut guard, &incoming_state)?
    };

    // 3. Exchange the code.
    let token_set = exchange_code(&state.http, &config, &code, &pending.verifier)
        .await
        .map_err(map_oauth_error)?;

    // 4. 身份唯一来源：验签 id_token 的 sub（ADR-039）。请求了 openid scope，
    //    provider 必须返回 id_token；缺失或验签失败都 fail-closed，绝不退回
    //    「解码 access token 或调 /account/me」的旧路径。
    let id_token = token_set.id_token.as_deref().ok_or_else(|| {
        AppError::new(
            ledger_error_codes::ErrorCode::Unauthorized,
            "provider did not return an id_token; cannot establish identity",
        )
    })?;
    let account_id = oidc_verifier()
        .verify_id_token(&config.base_url, id_token, Some(&pending.nonce))
        .await
        .map_err(map_oauth_error)?;

    // 5. Profile claims are optional and never replace the verified identity.
    let (name, email) =
        match fetch_user_profile(&config.base_url, &token_set.access_token, &account_id).await {
            Some(profile) => {
                persist_user_profile(&profile);
                (profile.name, profile.email)
            }
            None => {
                clear_user_profile();
                (None, None)
            }
        };

    // 6. Persist to keychain.
    persist_token_set(&token_set).map_err(AppError::internal)?;
    persist_account_id(&account_id);
    state.session.set_logged_in(true);

    Ok(AuthSnapshot {
        logged_in: true,
        account_id: Some(account_id),
        name,
        email,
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
            name: None,
            email: None,
            scope: None,
            access_expired: false,
        });
    }
    let scope = store.get(KEYCHAIN_SCOPE).unwrap_or_default();
    let account_id = read_account_id();
    let mut name = read_profile_value(KEYCHAIN_NAME);
    let mut email = read_profile_value(KEYCHAIN_EMAIL);
    let expires_at_ms = store.get(KEYCHAIN_EXPIRES_AT).unwrap_or_default();
    let access_expired = expires_at_ms
        .parse::<u64>()
        .ok()
        .and_then(|millis| {
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(millis))
        })
        .map(|expires_at| std::time::SystemTime::now() >= expires_at)
        .unwrap_or(true);

    // Backfill profile fields for sessions created before they were persisted.
    // An expired access token is left to the background refresher.
    if !access_expired && (name.is_none() || email.is_none()) {
        if let Some(account_id) = account_id.as_deref() {
            let config = auth_config();
            if let Some(profile) = fetch_user_profile(&config.base_url, &access, account_id).await {
                persist_user_profile(&profile);
                name = profile.name;
                email = profile.email;
            }
        }
    }

    Ok(AuthSnapshot {
        logged_in: true,
        account_id,
        name,
        email,
        scope: if scope.is_empty() { None } else { Some(scope) },
        access_expired,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_logout(app: AppHandle, state: State<'_, AppState>) -> CommandResult<()> {
    let store = KeychainStore::new();
    let refresh = store.get(KEYCHAIN_REFRESH_TOKEN).unwrap_or_default();
    if !refresh.is_empty() {
        let config = auth_config();
        // Best-effort revoke: a network failure here must not block the local
        // cleanup, otherwise a flaky network leaves the user unable to log
        // back in. We log and continue.
        if let Err(error) = revoke(&state.http, &config, &refresh).await {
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

/// 进程内共享的 OIDC 验签器：缓存 discovery 结果与 JWKS 公钥（含 kid 轮换时
/// 重取）。base_url 是常量（NW_BASE_URL），缓存安全。身份只认验签过的
/// id_token 的 sub（ADR-039）。
fn oidc_verifier() -> &'static OidcVerifier {
    static VERIFIER: OnceLock<OidcVerifier> = OnceLock::new();
    VERIFIER.get_or_init(|| OidcVerifier::new(NW_CLIENT_ID))
}

fn persist_account_id(account_id: &str) {
    let _ = KeychainStore::new().set(KEYCHAIN_ACCOUNT_ID, account_id);
}

async fn fetch_user_profile(
    base_url: &str,
    access_token: &str,
    account_id: &str,
) -> Option<UserInfo> {
    match oidc_verifier().fetch_userinfo(base_url, access_token).await {
        Ok(profile) if profile.sub == account_id => Some(profile),
        Ok(_) => {
            tracing::warn!("userinfo sub does not match the verified id_token; ignoring profile");
            None
        }
        Err(error) => {
            tracing::warn!("failed to fetch userinfo; keeping the session active: {error}");
            None
        }
    }
}

fn persist_user_profile(profile: &UserInfo) {
    let store = KeychainStore::new();
    for (reference, value) in [
        (KEYCHAIN_NAME, profile.name.as_deref()),
        (KEYCHAIN_EMAIL, profile.email.as_deref()),
    ] {
        match value {
            Some(value) if !value.is_empty() => {
                let _ = store.set(reference, value);
            }
            _ => {
                let _ = store.delete(reference);
            }
        }
    }
}

fn clear_user_profile() {
    let store = KeychainStore::new();
    for reference in [KEYCHAIN_NAME, KEYCHAIN_EMAIL] {
        let _ = store.delete(reference);
    }
}

fn clear_token_store() {
    let store = KeychainStore::new();
    for reference in [
        KEYCHAIN_ACCESS_TOKEN,
        KEYCHAIN_REFRESH_TOKEN,
        KEYCHAIN_SCOPE,
        KEYCHAIN_EXPIRES_AT,
        KEYCHAIN_ACCOUNT_ID,
        KEYCHAIN_NAME,
        KEYCHAIN_EMAIL,
    ] {
        let _ = store.delete(reference);
    }
}

fn read_account_id() -> Option<String> {
    read_profile_value(KEYCHAIN_ACCOUNT_ID)
}

fn read_profile_value(reference: &str) -> Option<String> {
    let value = KeychainStore::new().get(reference).unwrap_or_default();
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
        OAuthError::CodeRejected(_)
        | OAuthError::TokenExchange { .. }
        | OAuthError::InvalidIdToken(_) => AppError::new(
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
                .timeout(ledger_oauth::HTTP_TIMEOUT)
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
                    // 刷新时同样验签新 id_token 的 sub 并更新 keychain；验签失败
                    // 只告警不登出（token 本身由 nw 签发，身份是展示态）。无
                    // id_token 时保留已存 account id（ADR-039）。
                    match new_set.id_token.as_deref() {
                        Some(id_token) => {
                            match oidc_verifier()
                                .verify_id_token(&config.base_url, id_token, None)
                                .await
                            {
                                Ok(account_id) => persist_account_id(&account_id),
                                Err(error) => {
                                    tracing::warn!(
                                        "id_token verification failed during refresh: {error}"
                                    )
                                }
                            }
                        }
                        None => {
                            tracing::debug!(
                                "refresh returned no id_token; keeping stored account id"
                            )
                        }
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
    use super::*;

    fn pending_auth() -> PendingAuth {
        PendingAuth {
            state: "expected-state".into(),
            verifier: "verifier".into(),
            nonce: "nonce".into(),
        }
    }

    #[test]
    fn forged_state_does_not_consume_pending_flow() {
        let mut pending = Some(pending_auth());

        let error = take_pending_auth(&mut pending, "forged-state")
            .expect_err("forged state must be rejected");
        assert_eq!(
            error.message,
            "oauth state mismatch; refusing to exchange code"
        );

        let retained = pending.as_ref().expect("forged callback consumed flow");
        assert_eq!(retained.state, "expected-state");
        assert_eq!(retained.verifier, "verifier");

        let accepted = take_pending_auth(&mut pending, "expected-state")
            .expect("legitimate callback must still consume the retained flow");
        assert_eq!(accepted.verifier, "verifier");
        assert!(pending.is_none());
    }
}
