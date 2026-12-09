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
use ledger_settings::SettingsError;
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

/// Single keychain reference holding the whole session as JSON.
///
/// macOS authorizes keychain access per item, so storing each field in its
/// own item made the first launch show a cascade of keychain prompts; one
/// item needs at most one authorization. Stable across releases — changing
/// this orphans previously stored tokens.
const KEYCHAIN_SESSION: &str = "oauth-session";

/// Per-field references used before the single-item layout. Clearing the
/// session also deletes these so no orphaned secrets survive.
const LEGACY_KEYCHAIN_REFERENCES: &[&str] = &[
    "oauth-access-token",
    "oauth-refresh-token",
    "oauth-scope",
    "oauth-expires-at-ms",
    "oauth-account-id",
    "oauth-name",
    "oauth-email",
];

/// The persisted session: token set plus verified identity and profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSession {
    access_token: String,
    refresh_token: String,
    scope: String,
    expires_at_ms: u64,
    account_id: String,
    name: Option<String>,
    email: Option<String>,
}

/// Reads the stored session.
///
/// `Ok(None)` covers a missing or corrupted item. `Err` means the keychain
/// itself refused or failed (user denial, locked keychain): callers must not
/// delete anything in that case, because a denied prompt is not an empty
/// store.
fn read_session() -> Result<Option<StoredSession>, SettingsError> {
    let raw = match KeychainStore::new().get(KEYCHAIN_SESSION) {
        Ok(raw) => raw,
        // The store maps a missing item to `Unauthorized`.
        Err(SettingsError::Unauthorized(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(parse_session(&raw))
}

/// Empty or corrupted payloads read as "no session": a broken item never
/// authenticates anyone.
fn parse_session(raw: &str) -> Option<StoredSession> {
    if raw.is_empty() {
        return None;
    }
    serde_json::from_str(raw).ok()
}

fn write_session(session: &StoredSession) -> Result<(), String> {
    let raw = serde_json::to_string(session).map_err(|error| error.to_string())?;
    KeychainStore::new()
        .set(KEYCHAIN_SESSION, &raw)
        .map_err(|error| error.to_string())
}

/// True while the stored session still holds the refresh token we read.
///
/// Guards the read-modify-write paths: a logout or a newer refresh during an
/// await must not be overwritten by a stale write.
fn session_unchanged(expected_refresh: &str) -> bool {
    matches!(read_session(), Ok(Some(current)) if current.refresh_token == expected_refresh)
}

fn expires_at(session: &StoredSession) -> Option<std::time::SystemTime> {
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(session.expires_at_ms))
}

fn expires_ms(token_set: &TokenSet) -> u64 {
    token_set
        .expires_at
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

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
        let stored = match read_session() {
            Ok(Some(_)) => true,
            Ok(None) => {
                // No session under the single-item layout: drop any legacy
                // per-field items so no orphaned secrets survive. The user
                // signs in again to create the merged item.
                clear_token_store();
                false
            }
            // A denied or locked keychain must not wipe the stored session.
            Err(_) => false,
        };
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
    let profile = fetch_user_profile(&config.base_url, &token_set.access_token, &account_id).await;

    // 6. Persist the whole session as one keychain item.
    let stored = StoredSession {
        access_token: token_set.access_token.clone(),
        refresh_token: token_set.refresh_token.clone(),
        scope: token_set.scope.clone(),
        expires_at_ms: expires_ms(&token_set),
        account_id: account_id.clone(),
        name: profile.as_ref().and_then(|profile| profile.name.clone()),
        email: profile.as_ref().and_then(|profile| profile.email.clone()),
    };
    write_session(&stored).map_err(AppError::internal)?;
    state.session.set_logged_in(true);
    let (name, email) = (stored.name, stored.email);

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
    // The keychain is the source of truth for the UI probe; mirror it into the
    // per-command gate so both always agree. A keychain error reads as logged
    // out without touching the stored session.
    let session = read_session().ok().flatten();
    state.session.set_logged_in(session.is_some());
    let Some(mut session) = session else {
        return Ok(AuthSnapshot {
            logged_in: false,
            account_id: None,
            name: None,
            email: None,
            scope: None,
            access_expired: false,
        });
    };
    let access_expired = expires_at(&session)
        .map(|expires_at| std::time::SystemTime::now() >= expires_at)
        .unwrap_or(true);

    // Backfill profile fields for sessions created before they were persisted.
    // An expired access token is left to the background refresher.
    if !access_expired && (session.name.is_none() || session.email.is_none()) {
        let config = auth_config();
        if let Some(profile) =
            fetch_user_profile(&config.base_url, &session.access_token, &session.account_id).await
        {
            session.name = profile.name;
            session.email = profile.email;
            // The background refresher may have written a newer token set
            // while the profile was fetched; never overwrite it with the
            // stale copy.
            if session_unchanged(&session.refresh_token) {
                if let Err(error) = write_session(&session) {
                    tracing::warn!(%error, "failed to persist backfilled profile");
                }
            }
        }
    }

    Ok(AuthSnapshot {
        logged_in: true,
        account_id: Some(session.account_id),
        name: session.name,
        email: session.email,
        scope: if session.scope.is_empty() {
            None
        } else {
            Some(session.scope)
        },
        access_expired,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn oauth_logout(app: AppHandle, state: State<'_, AppState>) -> CommandResult<()> {
    let refresh = read_session()
        .ok()
        .flatten()
        .map(|session| session.refresh_token)
        .unwrap_or_default();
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

/// 进程内共享的 OIDC 验签器：缓存 discovery 结果与 JWKS 公钥（含 kid 轮换时
/// 重取）。base_url 是常量（NW_BASE_URL），缓存安全。身份只认验签过的
/// id_token 的 sub（ADR-039）。
fn oidc_verifier() -> &'static OidcVerifier {
    static VERIFIER: OnceLock<OidcVerifier> = OnceLock::new();
    VERIFIER.get_or_init(|| OidcVerifier::new(NW_CLIENT_ID))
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

fn clear_token_store() {
    let store = KeychainStore::new();
    let _ = store.delete(KEYCHAIN_SESSION);
    for reference in LEGACY_KEYCHAIN_REFERENCES {
        let _ = store.delete(reference);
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
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let Ok(Some(session)) = read_session() else {
                continue;
            };
            if session.refresh_token.is_empty() {
                continue;
            }
            let Some(expires_at) = expires_at(&session) else {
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
            match refresh_token(&http, &config, &session.refresh_token).await {
                Ok(new_set) => {
                    // Captured before the struct update moves the session.
                    let expected_refresh = session.refresh_token.clone();
                    let mut updated = StoredSession {
                        access_token: new_set.access_token.clone(),
                        refresh_token: new_set.refresh_token.clone(),
                        scope: new_set.scope.clone(),
                        expires_at_ms: expires_ms(&new_set),
                        // Keep the verified identity and profile by default.
                        ..session
                    };
                    // 刷新时同样验签新 id_token 的 sub 并更新 keychain；验签失败
                    // 只告警不登出（token 本身由 nw 签发，身份是展示态）。无
                    // id_token 时保留已存 account id（ADR-039）。
                    match new_set.id_token.as_deref() {
                        Some(id_token) => {
                            match oidc_verifier()
                                .verify_id_token(&config.base_url, id_token, None)
                                .await
                            {
                                Ok(account_id) => updated.account_id = account_id,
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
                    // A logout or a newer refresh during the network calls
                    // must not be resurrected by this write.
                    if !session_unchanged(&expected_refresh) {
                        continue;
                    }
                    if let Err(error) = write_session(&updated) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn stored_session() -> StoredSession {
        StoredSession {
            access_token: String::from("access"),
            refresh_token: String::from("refresh"),
            scope: String::from("openid"),
            expires_at_ms: 1_800_000_000_000,
            account_id: String::from("account-1"),
            name: Some(String::from("World")),
            email: Some(String::from("world@example.com")),
        }
    }

    #[test]
    fn session_json_round_trips() {
        let session = stored_session();
        let raw = serde_json::to_string(&session).expect("serialize session");
        let parsed = parse_session(&raw).expect("stored session must parse");
        assert_eq!(parsed.access_token, "access");
        assert_eq!(parsed.refresh_token, "refresh");
        assert_eq!(parsed.scope, "openid");
        assert_eq!(parsed.expires_at_ms, 1_800_000_000_000);
        assert_eq!(parsed.account_id, "account-1");
        assert_eq!(parsed.name.as_deref(), Some("World"));
        assert_eq!(parsed.email.as_deref(), Some("world@example.com"));
    }

    #[test]
    fn empty_or_corrupted_payloads_read_as_no_session() {
        assert!(parse_session("").is_none());
        assert!(parse_session("not json").is_none());
        // Missing fields must not deserialize into an authenticated session.
        assert!(parse_session("{}").is_none());
    }

    #[test]
    fn expiry_conversion_covers_boundaries() {
        let mut session = stored_session();
        session.expires_at_ms = 0;
        assert_eq!(expires_at(&session), Some(std::time::UNIX_EPOCH));
        session.expires_at_ms = u64::MAX;
        // Far-future expiry still converts on this platform; it simply never
        // expires in practice.
        let far_future = expires_at(&session).expect("far-future expiry converts");
        assert!(far_future > std::time::SystemTime::now());

        let token_set = TokenSet {
            access_token: String::from("access"),
            refresh_token: String::from("refresh"),
            scope: String::from("openid"),
            id_token: None,
            expires_at: std::time::UNIX_EPOCH + std::time::Duration::from_millis(42),
        };
        assert_eq!(expires_ms(&token_set), 42);
        // A pre-epoch timestamp must not underflow.
        let ancient = TokenSet {
            expires_at: std::time::UNIX_EPOCH - std::time::Duration::from_secs(1),
            ..token_set
        };
        assert_eq!(expires_ms(&ancient), 0);
    }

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
