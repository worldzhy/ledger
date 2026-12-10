//! Workspace settings: model endpoints, connection registry, policy and
//! credential store (ADR-024 decision twelve, ADR-044).
//!
//! Model endpoints remain application-level JSON configuration. Project
//! connections, catalogs and policies live only in `.ledger/ledger.db`; the
//! OS keychain remains the sole credential store.

use std::fs;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::Serialize;

pub mod catalog;
pub mod config;
pub mod credentials;
pub mod policy;

pub use ledger_types::path::{ledger_dir, LEDGER_DIR};
pub use ledger_types::{now, sha256_hex};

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
/// strictly limited. The rule itself lives in `ledger_types::is_valid_id`.
pub fn validate_id(id: &str) -> Result<(), SettingsError> {
    if ledger_types::is_valid_id(id) {
        Ok(())
    } else {
        Err(SettingsError::InvalidRequest(format!(
            "invalid identifier `{id}`"
        )))
    }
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
    #[error("database: {0}")]
    Database(#[from] ledger_db::DbError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}
