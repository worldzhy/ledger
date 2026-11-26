//! Project-scoped settings: model endpoints, database connections and
//! approval grants. Secrets never live here; `credentialRef` points into the
//! OS keychain (ADR-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::tools::ToolCategory;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DbDriver {
    Sqlite,
    Postgres,
    S3,
    Http,
    Snowflake,
}

impl DbDriver {
    pub fn label(self) -> &'static str {
        match self {
            DbDriver::Sqlite => "SQLite",
            DbDriver::Postgres => "PostgreSQL",
            DbDriver::S3 => "S3",
            DbDriver::Http => "HTTP",
            DbDriver::Snowflake => "Snowflake",
        }
    }
}

/// A connection without its credentials.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub label: String,
    pub driver: DbDriver,
    pub read_only: bool,
    /// Source address: `s3://bucket/prefix` or an absolute HTTP URL; empty for
    /// SQL drivers, whose DSN lives in the keychain.
    #[serde(default)]
    pub endpoint: String,
    /// Keychain account holding the DSN or credential JSON.
    pub credential_ref: String,
}

/// An OpenAI-compatible endpoint without its API key.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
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

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub endpoint_id: Option<String>,
    pub endpoints: Vec<ModelEndpoint>,
}

/// A permanent project-level approval (ADR-007 decision three).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyGrant {
    pub tool: String,
    pub target: String,
    pub category: ToolCategory,
    pub created_at: String,
}

/// Which external effect a connection grant covers (ADR-011 decision five).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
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
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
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
/// The default is closed: no samples leave the device until a project enables
/// them and names the columns that may be sent. `rows` is clamped by the
/// assembler to 1..=5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SamplePolicy {
    pub enabled: bool,
    pub rows: u32,
    /// Column names explicitly allowed to leave the device; empty means none.
    pub columns: Vec<String>,
    /// Samples may go to a public endpoint only with this project-level opt-in.
    /// Raw data (L4) never may, regardless of this switch.
    pub allow_public_endpoint: bool,
}

impl Default for SamplePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            rows: 3,
            columns: Vec::new(),
            allow_public_endpoint: false,
        }
    }
}

/// Which layers may leave the device (ADR-008 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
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

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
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
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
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
        assert!(!policy.context.samples.enabled);
        assert!(policy.context.samples.columns.is_empty());
        assert!(!policy.context.samples.allow_public_endpoint);
        assert_eq!(policy.context.samples.rows, 3);
        assert_eq!(policy.context.token_budget, 12_000);
    }
}
