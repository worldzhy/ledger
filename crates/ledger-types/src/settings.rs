//! Project-scoped settings: model endpoints, database connections and
//! approval grants. Secrets never live here; `credentialRef` points into the
//! OS keychain (ADR-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::tools::ToolCategory;

/// How the user wants the interface to be localized (ADR-017 decision one).
///
/// `System` follows the host locale at startup; `Chinese` / `English` pin the
/// interface. Stored in the application config, never in a project directory.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum LanguagePreference {
    #[default]
    System,
    Chinese,
    English,
}

/// The resolved, effective language the interface renders in (ADR-017
/// decision two).
///
/// Unlike `LanguagePreference` this never contains `System`: it is resolved
/// once at startup by the host and re-resolved on an in-app switch.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum Locale {
    Chinese,
    English,
}

impl Locale {
    /// `zh-CN` for `Chinese`, `en` for `English` — used to set
    /// `document.documentElement.lang` (ADR-017 decision six).
    pub fn html_lang(self) -> &'static str {
        match self {
            Locale::Chinese => "zh-CN",
            Locale::English => "en",
        }
    }
}

/// An OpenAI-compatible endpoint without its API key.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpoint {
    pub id: String,
    pub label: String,
    /// Base URL including the version segment, e.g. `http://127.0.0.1:11434/v1`.
    pub base_url: String,
    pub model: String,
    /// Keychain account holding the API key; empty for keyless local endpoints.
    pub credential_ref: String,
}

/// An endpoint as shown in the interface, annotated with the locality rule.
///
/// `is_private` is computed by the backend so the interface does not have to
/// duplicate `is_private_endpoint`.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpointView {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub is_private: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub endpoint_id: Option<String>,
    pub endpoints: Vec<ModelEndpoint>,
}

/// A permanent project-level approval (ADR-007 decision three).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PolicyGrant {
    pub tool: String,
    pub target: String,
    pub category: ToolCategory,
    pub created_at: String,
}

/// Which external effect a connection grant covers (ADR-011 decision five).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum PolicyAction {
    Read,
    Write,
}

impl PolicyAction {
    pub fn label(self) -> &'static str {
        match self {
            PolicyAction::Read => "读取",
            PolicyAction::Write => "写入",
        }
    }
}

/// Resource value that covers every resource of a connection.
pub const ANY_RESOURCE: &str = "*";

/// A permanent approval for one connection resource (ADR-011 decision five).
///
/// `fingerprint` is the destination key of the connection at grant time, so
/// changing the DSN or endpoint invalidates the grant.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionGrant {
    pub connection_id: String,
    pub resource: String,
    pub action: PolicyAction,
    pub fingerprint: String,
    pub created_at: String,
}

/// L3 sample policy (ADR-008 decisions two and three).
///
/// The default is closed: no samples leave the device until a project names
/// both the endpoints that may receive them and the columns that may be sent.
/// Private and public endpoints are granted alike, so a local model is not
/// preferred implicitly. `rows` is clamped by the assembler to 1..=5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", default)]
pub struct SamplePolicy {
    pub rows: u32,
    /// Column names explicitly allowed to leave the device; empty means none.
    pub columns: Vec<String>,
    /// Endpoint ids that may receive samples; empty means no samples at all.
    pub allowed_endpoints: Vec<String>,
}

impl Default for SamplePolicy {
    fn default() -> Self {
        Self {
            rows: 3,
            columns: Vec::new(),
            allowed_endpoints: Vec::new(),
        }
    }
}

/// Which layers may leave the device (ADR-008 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextPolicy {
    pub samples: SamplePolicy,
    /// Approximate cap on the assembled workspace context, in tokens.
    /// `0` disables the cap; the default protects against unbounded growth.
    pub token_budget: u32,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            samples: SamplePolicy::default(),
            token_budget: 12_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPolicy {
    pub version: u32,
    pub grants: Vec<PolicyGrant>,
    pub connection_grants: Vec<ConnectionGrant>,
    pub context: ContextPolicy,
}

impl Default for ProjectPolicy {
    fn default() -> Self {
        Self {
            version: 4,
            grants: Vec::new(),
            connection_grants: Vec::new(),
            context: ContextPolicy::default(),
        }
    }
}

/// Whether a model endpoint stays on the machine or a private network.
///
/// ADR-008 only lets samples leave the device for local or private endpoints
/// unless the project opts into a public one, and never lets raw data (L4)
/// leave it at all. Only literal addresses and well-known local suffixes are
/// trusted; an intranet hostname counts as public because it cannot be
/// verified without resolving it.
pub fn is_private_endpoint(url: &str) -> bool {
    let host = endpoint_host(url).to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Ok(std::net::IpAddr::V6(address)) => {
            let segments = address.segments();
            address.is_loopback()
                || segments[0] & 0xfe00 == 0xfc00
                || segments[0] & 0xffc0 == 0xfe80
        }
        Err(_) => false,
    }
}

/// Host part of `scheme://[user@]host[:port]/path`, without brackets for IPv6.
fn endpoint_host(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(stripped) = authority.strip_prefix('[') {
        return stripped.split(']').next().unwrap_or("");
    }
    authority.split(':').next().unwrap_or("")
}

/// Result of testing an endpoint or a connection.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TestOutcome {
    pub ok: bool,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_private_endpoints_are_recognised() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080/v1",
            "http://10.1.2.3/v1",
            "http://172.16.0.9/v1",
            "http://172.31.255.254/v1",
            "http://192.168.1.5:11434/v1",
            "http://169.254.1.1/v1",
            "http://[::1]:8000/v1",
            "http://[fd00::1]/v1",
            "http://[fe80::1]/v1",
            "http://box.local/v1",
            "http://ollama.internal/v1",
        ] {
            assert!(is_private_endpoint(url), "{url}");
        }

        for url in [
            "https://api.openai.com/v1",
            "https://example.com",
            "http://172.32.0.1/v1",
            "http://8.8.8.8/v1",
            "http://intranet/v1",
            "",
        ] {
            assert!(!is_private_endpoint(url), "{url}");
        }
    }

    #[test]
    fn sample_policy_is_closed_by_default() {
        let policy = ProjectPolicy::default();
        assert!(policy.context.samples.columns.is_empty());
        assert!(policy.context.samples.allowed_endpoints.is_empty());
        assert_eq!(policy.context.samples.rows, 3);
        assert_eq!(policy.context.token_budget, 12_000);
    }

    #[test]
    fn legacy_sample_policy_deserializes_to_closed() {
        let policy: SamplePolicy = serde_json::from_str(
            r#"{"enabled":true,"rows":4,"columns":["id"],"allowPublicEndpoint":true}"#,
        )
        .expect("legacy policy should still parse");
        assert_eq!(policy.rows, 4);
        assert_eq!(policy.columns, vec![String::from("id")]);
        assert!(policy.allowed_endpoints.is_empty());
    }
}
