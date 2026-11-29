//! Workspace settings: model endpoints, connection registry, policy and
//! credential store (ADR-024 decision twelve).
//!
//! These are the panels the settings UI reads and writes. They own the
//! `.ledger/model.json`, `.ledger/connections.json`, `.ledger/policy.json`
//! file shapes plus the OS keychain bridge.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

pub mod config;
pub mod credentials;
pub mod policy;

/// ADR-029: hidden global root. All per-project state lives under
/// `$LEDGER_HOME/projects/<project-dir-name>/` (or `~/.ledger/projects/...`).
///
/// `LEDGER_HOME` is a test hook — production does not set it. Tests set it
/// to a tempdir so they never touch the real user home.
pub const LEDGER_DIR: &str = ".ledger";

/// Resolves the per-project ledger root.
///
/// Rules:
/// - `$LEDGER_HOME` env var (test override) → `<LEDGER_HOME>/projects/<name>/`
/// - otherwise → `~/.ledger/projects/<name>/`
///
/// `<name>` is the project directory's file name.
pub fn ledger_dir(project_dir: &Path) -> PathBuf {
    let name = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("default")
        .to_string();
    let root = match std::env::var_os("LEDGER_HOME") {
        Some(home) => PathBuf::from(home),
        None => home_dir().join(LEDGER_DIR),
    };
    root.join("projects").join(name)
}

fn home_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home);
    }
    if let Some(userprofile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(userprofile);
    }
    PathBuf::from(".")
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn ensure_dir(path: &Path) -> Result<(), SettingsError> {
    fs::create_dir_all(path)?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, SettingsError> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), SettingsError> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    fs::write(path, text)?;
    Ok(())
}

/// Session and call identifiers are used as directory names, so they must be
/// strictly limited.
pub fn validate_id(id: &str) -> Result<(), SettingsError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        });
    if valid {
        Ok(())
    } else {
        Err(SettingsError::InvalidRequest(format!(
            "invalid identifier `{id}`"
        )))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Errors raised by the settings plane.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("credential error: {0}")]
    Credential(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}
