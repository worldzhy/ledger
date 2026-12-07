//! Tests for the ledger-oauth primitives.
//!
//! The RFC 7636 Appendix B vector is the canonical PKCE sanity check: it
//! pins the S256 derivation so a future refactor cannot silently change the
//! wire format.

use crate::pkce::{
    build_authorize_url, generate_nonce, parse_callback, s256_challenge_for_test, PkcePair,
};

#[test]
fn pkce_rfc_7636_appendix_b_vector() {
    // RFC 7636 Appendix B: verifier =
    // "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
    // expected challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = s256_challenge_for_test(verifier);
    assert_eq!(
        challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
        "S256 derivation must match RFC 7636 Appendix B"
    );
}

#[test]
fn pkce_pair_generates_verifier_and_matching_challenge() {
    let pair = PkcePair::generate();
    assert!(!pair.verifier.is_empty());
    assert!(!pair.challenge.is_empty());
    // challenge must be the S256 of the verifier.
    assert_eq!(pair.challenge, s256_challenge_for_test(&pair.verifier));
    // verifier must be base64url-no-pad alphabet (no '=' padding).
    assert!(!pair.verifier.contains('='));
}

#[test]
fn build_authorize_url_includes_all_rfc_6749_params() {
    let pkce = PkcePair {
        verifier: "test-verifier".into(),
        challenge: "test-challenge".into(),
    };
    let url = build_authorize_url(
        "https://nw.example.com",
        "ledger",
        "ledger://oauth/callback",
        "account.read",
        &pkce,
        "state-abc",
        "nonce-xyz",
    );
    assert!(url.starts_with("https://nw.example.com/oauth/authorize?"));
    assert!(url.contains("response_type=code"));
    assert!(url.contains("client_id=ledger"));
    assert!(url.contains("redirect_uri=ledger%3A%2F%2Foauth%2Fcallback"));
    assert!(url.contains("scope=account.read"));
    assert!(url.contains("code_challenge=test-challenge"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state=state-abc"));
    // OIDC（ADR-039）：authorize URL 必须携带 nonce。
    assert!(url.contains("nonce=nonce-xyz"));
}

#[test]
fn build_authorize_url_preserves_a_base_path_prefix() {
    // An issuer mounted under `/api` (e.g. staging nw) must keep that prefix
    // on the authorize endpoint — `Url::set_path` would silently drop it.
    let pkce = PkcePair {
        verifier: "v".into(),
        challenge: "c".into(),
    };
    let url = build_authorize_url(
        "https://staging.nw.example.com/api",
        "ledger",
        "ledger://oauth/callback",
        "openid",
        &pkce,
        "s",
        "n",
    );
    assert!(
        url.starts_with("https://staging.nw.example.com/api/oauth/authorize?"),
        "authorize URL must keep the base path prefix, got: {url}"
    );
}

#[test]
fn append_url_path_keeps_prefix_and_normalizes_slashes() {
    use crate::append_url_path;

    // base path prefix is preserved
    assert_eq!(
        append_url_path("https://nw.example.com/api", "/oauth/token").as_str(),
        "https://nw.example.com/api/oauth/token"
    );
    // trailing slash on the base does not produce a double slash
    assert_eq!(
        append_url_path("https://nw.example.com/api/", "oauth/token").as_str(),
        "https://nw.example.com/api/oauth/token"
    );
    // a base with no path behaves exactly as before (backward compatible)
    assert_eq!(
        append_url_path("https://nw.example.com", "/oauth/authorize").as_str(),
        "https://nw.example.com/oauth/authorize"
    );
    // discovery well-known path
    assert_eq!(
        append_url_path(
            "https://nw.example.com/api",
            ".well-known/openid-configuration"
        )
        .as_str(),
        "https://nw.example.com/api/.well-known/openid-configuration"
    );
}

#[test]
fn generate_nonce_is_high_entropy_and_url_safe() {
    let nonce = generate_nonce();
    assert!(!nonce.is_empty());
    assert!(
        !nonce.contains('='),
        "nonce must be base64url without padding"
    );
    assert_ne!(nonce, generate_nonce(), "nonces must be random");
}

#[test]
fn parse_callback_extracts_code_and_state() {
    let url = "ledger://oauth/callback?code=abc123&state=xyz789";
    let (code, state) = parse_callback(url, "ledger://oauth/callback").expect("parse");
    assert_eq!(code, "abc123");
    assert_eq!(state, "xyz789");
}

#[test]
fn parse_callback_rejects_wrong_scheme() {
    let url = "https://nw.example.com/callback?code=abc&state=xyz";
    let err = parse_callback(url, "ledger://oauth/callback").expect_err("must reject");
    assert!(matches!(err, crate::error::OAuthError::InvalidCallback(_)));
}

#[test]
fn parse_callback_rejects_an_unregistered_host_or_path() {
    for url in [
        "ledger://attacker/callback?code=abc&state=xyz",
        "ledger://oauth/not-callback?code=abc&state=xyz",
    ] {
        let err = parse_callback(url, "ledger://oauth/callback").expect_err("must reject");
        assert!(matches!(err, crate::error::OAuthError::InvalidCallback(_)));
    }
}

#[test]
fn parse_callback_rejects_missing_code() {
    let url = "ledger://oauth/callback?state=xyz";
    let err = parse_callback(url, "ledger://oauth/callback").expect_err("must reject");
    assert!(matches!(err, crate::error::OAuthError::InvalidCallback(_)));
}

#[test]
fn parse_callback_rejects_missing_state() {
    let url = "ledger://oauth/callback?code=abc";
    let err = parse_callback(url, "ledger://oauth/callback").expect_err("must reject");
    assert!(matches!(err, crate::error::OAuthError::InvalidCallback(_)));
}
