//! Compatibility shim: policy IO and grant helpers now live in
//! `ledger_orchestration::policy` and pure predicates live in
//! `ledger_types::policy`. This module re-exports them so existing
//! consumers (`crate::policy::...`) keep working during the migration.
//!
//! New code should import directly:
//! - IO / grant helpers: `ledger_orchestration::policy::{load, save, grant, grant_connection, POLICY_FILE, POLICY_VERSION, path}`
//! - Destination fingerprint: `ledger_orchestration::credentials::destination_key`
//! - Pure predicates: `ledger_types::policy::{is_granted, revoke, is_connection_granted, revoke_connection, ConnectionKey}`

pub use ledger_orchestration::credentials::destination_key;
pub use ledger_orchestration::policy::{
    grant, grant_connection, path, save, POLICY_FILE, POLICY_VERSION,
};
pub use ledger_types::policy::{
    is_connection_granted, is_granted, revoke, revoke_connection, ConnectionKey,
};

// Re-export load separately because its error type differs (DataError vs ToolError).
pub use ledger_orchestration::policy::load;
