//! Workspace policy.json read/write and grant-side-effect helpers.
//!
//! Pure grant predicates (is_granted / revoke / is_connection_granted) live
//! in `ledger_types::policy`; this module owns the IO and the helpers that
//! need `store::now()` or `store::sha256_hex`.

use std::path::{Path, PathBuf};

use ledger_types::tools::ToolCategory;
use ledger_types::{ConnectionGrant, PolicyAction, PolicyGrant, ProjectPolicy};

use crate::store;

pub const POLICY_FILE: &str = "policy.json";
pub const POLICY_VERSION: u32 = 4;

pub fn path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(POLICY_FILE)
}

pub fn load(workspace: &Path) -> Result<ProjectPolicy, crate::error::DataError> {
    let mut policy: ProjectPolicy = store::read_json(&path(workspace))?;
    if policy.version < POLICY_VERSION {
        migrate_grants(&mut policy);
        policy.version = POLICY_VERSION;
    }
    Ok(policy)
}

/// Workspace tools were recorded with the external categories before v4. A
/// stored grant must follow its tool to the new local category, otherwise the
/// user is asked again for an approval they already gave.
fn migrate_grants(policy: &mut ProjectPolicy) {
    for grant in &mut policy.grants {
        grant.category = match (grant.tool.as_str(), grant.category) {
            ("workspace.read", ToolCategory::InboundRead) => ToolCategory::LocalRead,
            ("workspace.write", ToolCategory::OutboundWrite) => ToolCategory::LocalWrite,
            (_, category) => category,
        };
    }
}

pub fn save(workspace: &Path, policy: &ProjectPolicy) -> Result<(), crate::error::DataError> {
    Ok(store::write_json(&path(workspace), policy)?)
}

/// Adds a grant if the same triple is not present yet. Uses `store::now()` for
/// the created_at timestamp, so this helper lives here rather than in core.
pub fn grant(policy: &mut ProjectPolicy, tool: &str, target: &str, category: ToolCategory) -> bool {
    if ledger_types::policy::is_granted(policy, tool, target, category) {
        return false;
    }
    policy.grants.push(PolicyGrant {
        tool: tool.to_string(),
        target: target.to_string(),
        category,
        created_at: store::now(),
    });
    true
}

/// Adds a connection grant if the same key is not present yet. Uses
/// `store::now()` for the created_at timestamp.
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
    policy.connection_grants.push(ConnectionGrant {
        connection_id: key.connection_id.clone(),
        resource: key.resource.clone(),
        action: key.action,
        fingerprint: key.fingerprint.clone(),
        created_at: store::now(),
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_round_trips_through_the_workspace_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let mut policy = ProjectPolicy::default();
        grant(
            &mut policy,
            "data.fetch",
            "https://api.example.com",
            ToolCategory::OutboundWrite,
        );
        save(workspace, &policy).expect("save");
        let loaded = load(workspace).expect("load");
        assert_eq!(loaded.grants.len(), 1);
        assert_eq!(loaded.version, POLICY_VERSION);
    }

    #[test]
    fn loading_a_v3_policy_moves_workspace_grants_to_local_categories() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let mut legacy = ProjectPolicy {
            version: 3,
            ..ProjectPolicy::default()
        };
        for (tool, target, category) in [
            ("workspace.read", "data/in.csv", ToolCategory::InboundRead),
            (
                "workspace.write",
                "scripts/build.py",
                ToolCategory::OutboundWrite,
            ),
            (
                "data.fetch",
                "https://example.com",
                ToolCategory::OutboundWrite,
            ),
        ] {
            legacy.grants.push(PolicyGrant {
                tool: String::from(tool),
                target: String::from(target),
                category,
                created_at: String::from("2026-01-01T00:00:00Z"),
            });
        }
        save(workspace, &legacy).expect("save");

        let loaded = load(workspace).expect("load");
        assert_eq!(loaded.version, POLICY_VERSION);
        assert_eq!(loaded.grants[0].category, ToolCategory::LocalRead);
        assert_eq!(loaded.grants[1].category, ToolCategory::LocalWrite);
        assert_eq!(loaded.grants[2].category, ToolCategory::OutboundWrite);
    }

    #[test]
    fn a_legacy_policy_file_loads_with_closed_context_defaults() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        store::ensure_dir(&store::ledger_dir(workspace)).expect("ledger dir");
        std::fs::write(
            path(workspace),
            r#"{"version":1,"grants":[{"tool":"db.query","target":"erp","category":"inboundRead","createdAt":"2026-01-01T00:00:00Z"}]}"#,
        )
        .expect("legacy policy");
        let loaded = load(workspace).expect("load");
        assert_eq!(loaded.version, POLICY_VERSION);
        assert_eq!(loaded.grants.len(), 1);
        assert!(loaded.connection_grants.is_empty());
        assert!(loaded.context.samples.allowed_endpoints.is_empty());
        assert!(loaded.context.samples.columns.is_empty());
    }

    #[test]
    fn context_settings_round_trip_through_the_policy_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let mut policy = ProjectPolicy::default();
        policy.context.samples.rows = 5;
        policy.context.samples.columns = vec![String::from("order_id")];
        policy.context.samples.allowed_endpoints = vec![String::from("local")];
        save(workspace, &policy).expect("save");
        let loaded = load(workspace).expect("load");
        assert_eq!(
            loaded.context.samples.allowed_endpoints,
            vec!["local".to_string()]
        );
        assert_eq!(loaded.context.samples.rows, 5);
        assert_eq!(loaded.context.samples.columns, vec!["order_id"]);
    }
}
