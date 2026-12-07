//! OIDC 依赖方能力：discovery、JWKS 与 id_token 验签（ADR-039）。
//!
//! ledger 的身份唯一来源是「验签过的 id_token 的 `sub`」。本模块实现标准
//! OIDC 客户端逻辑，与具体 provider 无关：
//! - 通过 `{base}/.well-known/openid-configuration` 发现 `issuer` 与 `jwks_uri`；
//! - 拉取 JWKS，按 `kid` 选 RSA 公钥并缓存，`kid` 未命中时重取一次（密钥轮换窗口）；
//! - 用 RS256 验签并校验 `iss` / `aud` / `exp`，首次回调额外比对 `nonce`，返回 `sub`。
//!
//! 任何一步失败都返回错误（fail-closed）：身份绝不由未验签的 token 决定。

use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::append_url_path;
use crate::error::{OAuthError, OAuthResult};

/// discovery 文档中我们需要的字段（OpenID Connect Discovery §3）。
#[derive(Debug, Clone, Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    jwks_uri: String,
    userinfo_endpoint: String,
}

/// Standard OIDC userinfo claims used by the account display.
#[derive(Debug, Clone, Deserialize)]
pub struct UserInfo {
    pub sub: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

/// JWKS 中的一个 JWK。只支持 RSA（`kty = "RSA"`），`n`/`e` 为 base64url。
#[derive(Debug, Clone, Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Jwks {
    #[serde(default)]
    keys: Vec<Jwk>,
}

/// id_token claims 中我们读取的部分。`iss` / `aud` / `exp` 由 jsonwebtoken 的
/// `Validation` 校验，无需在此重复声明。
#[derive(Debug, Deserialize)]
struct IdTokenClaims {
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
}

/// 缓存 discovery 结果与 JWKS 公钥。`base_url` 变化时整体失效（测试里每个
/// mock server 一个 base_url，生产里 base_url 恒定）。
#[derive(Default)]
struct Cache {
    base_url: Option<String>,
    issuer: Option<String>,
    jwks_uri: Option<String>,
    userinfo_endpoint: Option<String>,
    keys: Vec<Jwk>,
}

/// 验签器：持有一个 HTTP client、期望的 `aud`（client_id）与 JWKS 缓存。
pub struct OidcVerifier {
    http: reqwest::Client,
    client_id: String,
    cache: Mutex<Cache>,
}

impl OidcVerifier {
    pub fn new(client_id: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent("ledger/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            client_id: client_id.into(),
            cache: Mutex::new(Cache::default()),
        }
    }

    /// 验签 id_token，返回受信的 `sub`。
    ///
    /// `expected_nonce`：首次授权回调传 `Some(nonce)` 强制比对；刷新时传
    /// `None`（刷新得到的 id_token 不强制携带 nonce，OIDC Core §12.2）。
    pub async fn verify_id_token(
        &self,
        base_url: &str,
        id_token: &str,
        expected_nonce: Option<&str>,
    ) -> OAuthResult<String> {
        // 1. 头部必须先声明 RS256 + kid，拒绝 none / HS256 等算法混淆。
        let header = jsonwebtoken::decode_header(id_token)
            .map_err(|e| OAuthError::InvalidIdToken(format!("unreadable header: {e}")))?;
        if header.alg != Algorithm::RS256 {
            return Err(OAuthError::InvalidIdToken(format!(
                "unexpected alg: {:?}",
                header.alg
            )));
        }
        let kid = header
            .kid
            .ok_or_else(|| OAuthError::InvalidIdToken("missing `kid` header".into()))?;

        let mut cache = self.cache.lock().await;

        // 2. discovery（按 base_url 缓存）。
        if cache.base_url.as_deref() != Some(base_url) || cache.issuer.is_none() {
            let doc = self.fetch_discovery(base_url).await?;
            cache.base_url = Some(base_url.to_string());
            cache.issuer = Some(doc.issuer);
            cache.jwks_uri = Some(doc.jwks_uri);
            cache.userinfo_endpoint = Some(doc.userinfo_endpoint);
            cache.keys.clear();
        }
        let issuer = cache.issuer.clone().expect("issuer set above");
        let jwks_uri = cache.jwks_uri.clone().expect("jwks_uri set above");

        // 3. 按 kid 选公钥；未命中则重取 JWKS 一次（轮换窗口）。
        let jwk = match find_key(&cache.keys, &kid) {
            Some(k) => k.clone(),
            None => {
                let keys = self.fetch_jwks(&jwks_uri).await?;
                cache.keys = keys;
                find_key(&cache.keys, &kid)
                    .cloned()
                    .ok_or_else(|| OAuthError::InvalidIdToken(format!("no JWK for kid `{kid}`")))?
            }
        };
        // 验签不再需要网络，释放锁。
        drop(cache);

        // 4. RS256 验签 + iss/aud/exp 校验。
        let key = decoding_key(&jwk)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[issuer.as_str()]);
        validation.set_audience(&[self.client_id.as_str()]);
        validation.validate_exp = true;
        let claims = jsonwebtoken::decode::<IdTokenClaims>(id_token, &key, &validation)
            .map_err(|e| OAuthError::InvalidIdToken(format!("validation failed: {e}")))?
            .claims;

        // 5. 首次回调比对 nonce（防重放）。
        if let Some(expected) = expected_nonce {
            if claims.nonce.as_deref() != Some(expected) {
                return Err(OAuthError::InvalidIdToken("nonce mismatch".into()));
            }
        }
        Ok(claims.sub)
    }

    /// Fetches profile claims from the discovered userinfo endpoint.
    pub async fn fetch_userinfo(
        &self,
        base_url: &str,
        access_token: &str,
    ) -> OAuthResult<UserInfo> {
        let userinfo_endpoint = {
            let mut cache = self.cache.lock().await;
            if cache.base_url.as_deref() != Some(base_url) || cache.issuer.is_none() {
                let doc = self.fetch_discovery(base_url).await?;
                cache.base_url = Some(base_url.to_string());
                cache.issuer = Some(doc.issuer);
                cache.jwks_uri = Some(doc.jwks_uri);
                cache.userinfo_endpoint = Some(doc.userinfo_endpoint);
                cache.keys.clear();
            }
            cache
                .userinfo_endpoint
                .clone()
                .expect("userinfo_endpoint set above")
        };

        let resp = self
            .http
            .get(userinfo_endpoint)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| OAuthError::Network(format!("userinfo: {e}")))?;
        if !resp.status().is_success() {
            return Err(OAuthError::Network(format!(
                "userinfo returned HTTP {}",
                resp.status()
            )));
        }
        resp.json::<UserInfo>()
            .await
            .map_err(|e| OAuthError::InvalidResponse(format!("userinfo body: {e}")))
    }

    async fn fetch_discovery(&self, base_url: &str) -> OAuthResult<DiscoveryDocument> {
        let url = append_url_path(base_url, ".well-known/openid-configuration").to_string();
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| OAuthError::Network(format!("discovery: {e}")))?;
        if !resp.status().is_success() {
            return Err(OAuthError::Network(format!(
                "discovery returned HTTP {}",
                resp.status()
            )));
        }
        resp.json::<DiscoveryDocument>()
            .await
            .map_err(|e| OAuthError::InvalidResponse(format!("discovery body: {e}")))
    }

    async fn fetch_jwks(&self, jwks_uri: &str) -> OAuthResult<Vec<Jwk>> {
        let resp = self
            .http
            .get(jwks_uri)
            .send()
            .await
            .map_err(|e| OAuthError::Network(format!("jwks: {e}")))?;
        if !resp.status().is_success() {
            return Err(OAuthError::Network(format!(
                "jwks returned HTTP {}",
                resp.status()
            )));
        }
        let jwks = resp
            .json::<Jwks>()
            .await
            .map_err(|e| OAuthError::InvalidResponse(format!("jwks body: {e}")))?;
        Ok(jwks.keys)
    }
}

fn find_key<'a>(keys: &'a [Jwk], kid: &str) -> Option<&'a Jwk> {
    keys.iter().find(|k| k.kid.as_deref() == Some(kid))
}

fn decoding_key(jwk: &Jwk) -> OAuthResult<DecodingKey> {
    if jwk.kty != "RSA" {
        return Err(OAuthError::InvalidIdToken(format!(
            "unsupported kty `{}`",
            jwk.kty
        )));
    }
    let n = jwk
        .n
        .as_deref()
        .ok_or_else(|| OAuthError::InvalidIdToken("JWK missing `n`".into()))?;
    let e = jwk
        .e
        .as_deref()
        .ok_or_else(|| OAuthError::InvalidIdToken("JWK missing `e`".into()))?;
    DecodingKey::from_rsa_components(n, e)
        .map_err(|err| OAuthError::InvalidIdToken(format!("bad RSA key: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, get_current_timestamp, EncodingKey, Header};
    use std::io::{Read, Write};

    // 测试专用 RSA 密钥对（仅本测试使用，非生产密钥）。公钥以 JWK n/e 注入
    // mock JWKS，私钥用于签 id_token。
    const PRIV_PEM: &str = concat!(
        "-----BEGIN PRIVATE KEY-----\n",
        "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDmwmoUrPysexSI\n",
        "CxOmwZ6UpwczCZn4u/DXRlGQ8KUsQe3btbtyVHATl89R4kFJ6WomEaiWNOF6oqyN\n",
        "aQxuKm7e8XmAyw7ECm4TVBfIN9e17yab9A+OoOHAg5GEvE62KrbM3L1UfM3qg52X\n",
        "lbXYj9gIV2lEBzesbH97sviNFjJrbLtd2h5qq4P8VqDuAjBiKRbrSkjIIYa+6qIG\n",
        "AnCaNo5fmE82mdZoDIj+w2HMmObnIr6FACMvhcmA8N7NRjwnMeyBc+owqrG/A0/P\n",
        "ttFEcPbDtz7DFkHH9UwgarrwEnhMHCaUBST8aexFfjMnYV4/G7GqDS9rAdAVmd4I\n",
        "K2pGj0ujAgMBAAECggEAQV82OiE/e4VqrZelu4oCaM5gpb7Elch4VCQhm1PxFvae\n",
        "ca2sKpltHr/VBbd5E31CiwJZpiPY9Kr9AxqNYPA4dIQoDap4xmTGBke+bQQU4f+c\n",
        "CnY7qgY9rhIXuWi3S7gSDTtDj5nDo/ohPP42g+FMLCDHO3Rn+zrJaruq2h09r1yW\n",
        "iThLXhKGD0Qc2sJYjFKMbWq9DvcxwgF9ZMztopMTKVivkRsol706EsZQ1uDmYrBF\n",
        "N29+GLB4m7E2RUOWKBqOAoZt6wQqa/FE/vBBLTjE6WjkyM/1HCG2Pe9l0wXj9KZv\n",
        "Isv4pwe7LmAJaeVqLlg9z9oyZTyzCoeuZYaUtxi2EQKBgQD0k056ExkfmDsXJqi8\n",
        "VOuLxH0b2kfjTYzibYmg3gpdyjQWQdv9MDurOJWbDYcaq+sHxNwdL/sWen94KCQ8\n",
        "Sn5ZEA1+IMw7xxk2rKS/NgiC2EjubpXXufYs2FKVB9ystlwjfCQ+A9swWafWwJiO\n",
        "5uGXEYGFD+mZGhxa1qUdHC/VpQKBgQDxieSSFLLLLKzCMJhr/WxqJFvMd8K9RCZa\n",
        "moIZWH+dXsNS78uWDhD8cKgBFVzKY6obFK7Tjoy/7di0vMS9tV3PGveACRyEePr9\n",
        "eV7J+flXkVataFHIOtp+kOdBwRwGSiCzde3tImoi1pYGqiTx0c82T0zXSXw0yW1z\n",
        "IHfnGz2ppwKBgQDIXDkpJqYpTPPzplcLWmJQ8RoxDCRiYTCuemAKanyBk1oSdce7\n",
        "5pyrS0K8cFujDP4RMkPEoX8ITjhI/lGZFsnlOpJjJolJ23SbZtncT26vinJM6klV\n",
        "HmI/IMSelH9C+m4HH/cs2snhFUG7W7JfN2PN96hskrmjFFHwVPGVJHdHhQKBgQDm\n",
        "KzU5T6ghnOz0EELvhYvuib9A1U8p9Otno50ecgsJ9+fB/OjQkY72QJSYk7bc1qSf\n",
        "MdJ3n3vY2dqMQOZqsY43cccwp34ZbwAe063UYvWM0N78WFC2sf7MZWE6c7807ybC\n",
        "XTrhos3pbPuCVljmZ71CT8c10L0fwGMgNmyMOpVEOQKBgDkD92xOAgMmFp/Fq6F6\n",
        "mojVQgzmOxjeeTvM2B7ZtN5cxN4qYFZ7sKDxnBScBu5tCihgH8LLgqUagCePMMVe\n",
        "3VW/meV86H1Afu17eA6p80wbPJmBwhg5jYJzz3nMhJ020YylRSyyG+gb6k9NDEjm\n",
        "bDJMnkC0Iw0DZXY8pNUo1uir\n",
        "-----END PRIVATE KEY-----\n",
    );
    const JWK_N: &str = "5sJqFKz8rHsUiAsTpsGelKcHMwmZ-Lvw10ZRkPClLEHt27W7clRwE5fPUeJBSelqJhGoljTheqKsjWkMbipu3vF5gMsOxApuE1QXyDfXte8mm_QPjqDhwIORhLxOtiq2zNy9VHzN6oOdl5W12I_YCFdpRAc3rGx_e7L4jRYya2y7XdoeaquD_Fag7gIwYikW60pIyCGGvuqiBgJwmjaOX5hPNpnWaAyI_sNhzJjm5yK-hQAjL4XJgPDezUY8JzHsgXPqMKqxvwNPz7bRRHD2w7c-wxZBx_VMIGq68BJ4TBwmlAUk_GnsRX4zJ2FePxuxqg0vawHQFZneCCtqRo9Low";
    const JWK_E: &str = "AQAB";
    const KID: &str = "test-1";

    /// 起一个 mock OP：服务 discovery 与 JWKS（同 base_url 两个路径）。
    fn serve_op() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let base_for_thread = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = if path.starts_with("/.well-known/openid-configuration") {
                    serde_json::json!({
                        "issuer": base_for_thread,
                        "jwks_uri": format!("{base_for_thread}/jwks.json"),
                        "userinfo_endpoint": format!("{base_for_thread}/userinfo"),
                    })
                    .to_string()
                } else if path.starts_with("/jwks.json") {
                    serde_json::json!({"keys":[{"kty":"RSA","kid":KID,"n":JWK_N,"e":JWK_E}]})
                        .to_string()
                } else if path.starts_with("/userinfo") {
                    serde_json::json!({
                        "sub": "user-1",
                        "name": "Test User",
                        "email": "test@example.com",
                    })
                    .to_string()
                } else {
                    "{}".to_string()
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });
        base
    }

    fn sign(
        issuer: &str,
        aud: &str,
        sub: &str,
        nonce: Option<&str>,
        exp_offset: i64,
        kid: &str,
    ) -> String {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_string());
        let now = get_current_timestamp() as i64;
        let mut claims = serde_json::json!({
            "iss": issuer, "aud": aud, "sub": sub,
            "exp": now + exp_offset, "iat": now,
        });
        if let Some(n) = nonce {
            claims["nonce"] = serde_json::Value::String(n.to_string());
        }
        let key = EncodingKey::from_rsa_pem(PRIV_PEM.as_bytes()).expect("test key");
        encode(&header, &claims, &key).expect("sign")
    }

    fn valid(base: &str) -> String {
        sign(base, "ledger", "user-1", Some("n-1"), 3600, KID)
    }

    #[tokio::test]
    async fn verifies_a_valid_id_token_and_returns_sub() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        // 首次验签即覆盖 kid 未命中 → 拉取 JWKS → 命中。
        let sub = v
            .verify_id_token(&base, &valid(&base), Some("n-1"))
            .await
            .expect("verify");
        assert_eq!(sub, "user-1");
    }

    #[tokio::test]
    async fn rejects_a_nonce_mismatch() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        let err = v
            .verify_id_token(&base, &valid(&base), Some("other"))
            .await
            .expect_err("must reject");
        assert!(matches!(err, OAuthError::InvalidIdToken(_)));
    }

    #[tokio::test]
    async fn rejects_an_expired_id_token() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        let token = sign(&base, "ledger", "user-1", Some("n-1"), -3600, KID);
        assert!(v.verify_id_token(&base, &token, Some("n-1")).await.is_err());
    }

    #[tokio::test]
    async fn rejects_a_wrong_audience() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        let token = sign(&base, "someone-else", "user-1", Some("n-1"), 3600, KID);
        assert!(v.verify_id_token(&base, &token, Some("n-1")).await.is_err());
    }

    #[tokio::test]
    async fn rejects_a_wrong_issuer() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        let token = sign(
            "https://evil.example",
            "ledger",
            "user-1",
            Some("n-1"),
            3600,
            KID,
        );
        assert!(v.verify_id_token(&base, &token, Some("n-1")).await.is_err());
    }

    #[tokio::test]
    async fn rejects_a_non_rs256_algorithm() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        // HS256 + kid 的算法混淆必须被拒（在第一步即拒，不发网络请求）。
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(KID.to_string());
        let claims = serde_json::json!({
            "iss": base, "aud": "ledger", "sub": "user-1",
            "exp": get_current_timestamp() + 3600,
        });
        let token =
            encode(&header, &claims, &EncodingKey::from_secret(b"secret")).expect("hs sign");
        let err = v
            .verify_id_token(&base, &token, None)
            .await
            .expect_err("must reject");
        assert!(matches!(err, OAuthError::InvalidIdToken(_)));
    }

    #[tokio::test]
    async fn rejects_a_kid_absent_from_the_jwks() {
        let base = serve_op();
        let v = OidcVerifier::new("ledger");
        // 未知 kid：JWKS 只有 test-1，重取后仍无 → fail-closed。
        let token = sign(&base, "ledger", "user-1", Some("n-1"), 3600, "unknown-kid");
        assert!(v.verify_id_token(&base, &token, Some("n-1")).await.is_err());
    }

    #[tokio::test]
    async fn fetches_profile_from_the_discovered_userinfo_endpoint() {
        let base = serve_op();
        let verifier = OidcVerifier::new("ledger");

        let profile = verifier
            .fetch_userinfo(&base, "access-token")
            .await
            .expect("fetch userinfo");

        assert_eq!(profile.sub, "user-1");
        assert_eq!(profile.name.as_deref(), Some("Test User"));
        assert_eq!(profile.email.as_deref(), Some("test@example.com"));
    }
}
