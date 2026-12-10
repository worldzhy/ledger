//! Project policy repository facade and grant snapshot helpers.
//!
//! Pure grant predicates live in `ledger_types::policy`; this module owns the
//! SQLite load/save boundary and helpers that stamp creation times.

use std::path::Path;

use ledger_types::tools::ToolCategory;
use ledger_types::{ConnectionGrant, PolicyGrant, ProjectPolicy};

use crate::{now, SettingsError};

pub const POLICY_VERSION: u32 = 6;

pub fn load(project_dir: &Path) -> Result<ProjectPolicy, SettingsError> {
    let mut policy = ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move { ledger_db::load_policy(&pool).await })
    })?;
    policy.version = POLICY_VERSION;
    Ok(policy)
}

/// Saves the complete policy snapshot, including context and both grant sets,
/// to the project database. No legacy grant migration is performed.
pub fn save(project_dir: &Path, policy: &ProjectPolicy) -> Result<(), SettingsError> {
    let policy = policy.clone();
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::save_policy(&pool, &policy).await })
    })?;
    Ok(())
}

/// Constructs a permanent tool grant without performing persistence.
pub fn grant_record(tool: &str, target: &str, category: ToolCategory) -> PolicyGrant {
    PolicyGrant {
        tool: tool.to_string(),
        target: target.to_string(),
        category,
        created_at: now(),
    }
}

/// Constructs a permanent connection grant without performing persistence.
pub fn connection_grant_record(key: &ledger_types::policy::ConnectionKey) -> ConnectionGrant {
    ConnectionGrant {
        connection_id: key.connection_id.clone(),
        resource: key.resource.clone(),
        action: key.action,
        fingerprint: key.fingerprint.clone(),
        created_at: now(),
    }
}

/// Adds a grant if the same triple is not present yet.
pub fn grant(policy: &mut ProjectPolicy, tool: &str, target: &str, category: ToolCategory) -> bool {
    if ledger_types::policy::is_granted(policy, tool, target, category) {
        return false;
    }
    policy.grants.push(grant_record(tool, target, category));
    true
}

/// Adds a connection grant if the same key is not present yet.
pub fn grant_connection(
    policy: &mut ProjectPolicy,
    key: &ledger_types::policy::ConnectionKey,
) -> bool {
    let exists = policy.connection_grants.iter().any(|grant| {
        grant.connection_id == key.connection_id
            && grant.resource == key.resource
            && grant.action == key.action
            && grant.fingerprint == key.fingerprint
    });
    if exists {
        return false;
    }
    policy.connection_grants.push(connection_grant_record(key));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_grants_and_revocations_round_trip_through_the_database() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let mut policy = load(project_dir).expect("defaults");
        assert_eq!(policy.version, POLICY_VERSION);
        assert!(policy.context.samples.allowed_endpoints.is_empty());
        assert!(policy.context.samples.columns.is_empty());

        assert!(grant(
            &mut policy,
            "http.fetch",
            "https://api.example.com",
            ToolCategory::OutboundDataTransfer,
        ));
        policy.context.samples.rows = 5;
        policy.context.samples.columns = vec![String::from("order_id")];
        policy.context.samples.allowed_endpoints = vec![String::from("local")];
        save(project_dir, &policy).expect("save");

        let mut loaded = load(project_dir).expect("load");
        assert_eq!(loaded.version, POLICY_VERSION);
        assert_eq!(loaded.grants.len(), 1);
        assert_eq!(loaded.context.samples.allowed_endpoints, vec!["local"]);
        assert_eq!(loaded.context.samples.rows, 5);
        assert_eq!(loaded.context.samples.columns, vec!["order_id"]);
        assert!(ledger_types::policy::revoke(
            &mut loaded,
            "http.fetch",
            "https://api.example.com",
            ToolCategory::OutboundDataTransfer,
        ));
        save(project_dir, &loaded).expect("revoke");
        assert!(load(project_dir).expect("load revoked").grants.is_empty());
        assert!(project_dir.join(".ledger/ledger.db").is_file());
    }
}
