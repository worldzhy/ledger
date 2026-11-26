use std::path::{Path, PathBuf};

use ledger_core::{
    ConnectionGrant, PolicyAction, PolicyGrant, ProjectPolicy, ToolCategory, ANY_RESOURCE,
};

use crate::error::ToolError;
use crate::store;

pub const POLICY_FILE: &str = "policy.json";
pub const POLICY_VERSION: u32 = 4;

pub fn path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(POLICY_FILE)
}

pub fn load(workspace: &Path) -> Result<ProjectPolicy, ToolError> {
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

pub fn save(workspace: &Path, policy: &ProjectPolicy) -> Result<(), ToolError> {
    Ok(store::write_json(&path(workspace), policy)?)
}

/// Binds a permanent grant to the actual destination, so editing a profile's
/// address, endpoint or credential invalidates existing approvals instead of
/// inheriting them. SQL profiles keep their old fingerprint because their
/// endpoint is empty and the DSN alone identifies the destination.
pub fn destination_key(profile: &str, endpoint: &str, material: &str) -> String {
    let hash = if endpoint.is_empty() {
        store::sha256_hex(material.as_bytes())
    } else {
        store::sha256_hex(format!("{endpoint}\0{material}").as_bytes())
    };
    format!("{profile}#{}", &hash[..12])
}

pub fn is_granted(
    policy: &ProjectPolicy,
    tool: &str,
    target: &str,
    category: ToolCategory,
) -> bool {
    policy
        .grants
        .iter()
        .any(|grant| grant.tool == tool && grant.target == target && grant.category == category)
}

/// Adds a grant if the same triple is not present yet.
pub fn grant(policy: &mut ProjectPolicy, tool: &str, target: &str, category: ToolCategory) -> bool {
    if is_granted(policy, tool, target, category) {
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

pub fn revoke(
    policy: &mut ProjectPolicy,
    tool: &str,
    target: &str,
    category: ToolCategory,
) -> bool {
    let before = policy.grants.len();
    policy.grants.retain(|grant| {
        !(grant.tool == tool && grant.target == target && grant.category == category)
    });
    policy.grants.len() != before
}

/// The binding used by connection tools (ADR-011 decision five).
#[derive(Debug, Clone)]
pub struct ConnectionKey {
    pub connection_id: String,
    pub resource: String,
    pub action: PolicyAction,
    pub fingerprint: String,
}

/// A grant on `*` covers every resource of the connection; a grant on one
/// resource does not authorize connection-wide operations such as discover.
pub fn is_connection_granted(policy: &ProjectPolicy, key: &ConnectionKey) -> bool {
    policy.connection_grants.iter().any(|grant| {
        grant.connection_id == key.connection_id
            && grant.action == key.action
            && grant.fingerprint == key.fingerprint
            && (grant.resource == key.resource || grant.resource == ANY_RESOURCE)
    })
}

pub fn grant_connection(policy: &mut ProjectPolicy, key: &ConnectionKey) -> bool {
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

/// Revokes every grant matching the connection, resource and action,
/// regardless of the fingerprint it was created with.
pub fn revoke_connection(
    policy: &mut ProjectPolicy,
    connection_id: &str,
    resource: &str,
    action: PolicyAction,
) -> bool {
    let before = policy.connection_grants.len();
    policy.connection_grants.retain(|grant| {
        !(grant.connection_id == connection_id
            && grant.resource == resource
            && grant.action == action)
    });
    policy.connection_grants.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_match_the_full_triple_and_revoke_removes_them() {
        let mut policy = ProjectPolicy::default();
        assert!(grant(
            &mut policy,
            "db.query",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(!grant(
            &mut policy,
            "db.query",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(is_granted(
            &policy,
            "db.query",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(!is_granted(
            &policy,
            "db.query",
            "other",
            ToolCategory::InboundRead
        ));

        assert!(revoke(
            &mut policy,
            "db.query",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(!is_granted(
            &policy,
            "db.query",
            "erp",
            ToolCategory::InboundRead
        ));
    }

    #[test]
    fn destination_keys_follow_the_endpoint_and_keep_the_sql_shape() {
        let sql = destination_key("conn", "", "sqlite:/db?mode=ro");
        assert_eq!(
            sql,
            format!("conn#{}", &store::sha256_hex(b"sqlite:/db?mode=ro")[..12])
        );

        let left = destination_key("conn", "https://example.com/a", "");
        let right = destination_key("conn", "https://example.com/b", "");
        assert_ne!(left, right);
    }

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

    fn key(resource: &str, fingerprint: &str) -> ConnectionKey {
        ConnectionKey {
            connection_id: String::from("sqlite-abc123"),
            resource: resource.to_string(),
            action: PolicyAction::Read,
            fingerprint: fingerprint.to_string(),
        }
    }

    #[test]
    fn connection_grants_bind_resource_action_and_fingerprint() {
        let mut policy = ProjectPolicy::default();
        let orders = key("orders", "sqlite-abc123#aaaa");
        assert!(grant_connection(&mut policy, &orders));
        assert!(!grant_connection(&mut policy, &orders));
        assert!(is_connection_granted(&policy, &orders));

        assert!(!is_connection_granted(
            &policy,
            &key("customers", "sqlite-abc123#aaaa")
        ));
        assert!(!is_connection_granted(
            &policy,
            &key("orders", "sqlite-abc123#bbbb")
        ));
        assert!(!is_connection_granted(
            &policy,
            &ConnectionKey {
                action: PolicyAction::Write,
                ..orders.clone()
            }
        ));
    }

    #[test]
    fn a_whole_connection_grant_covers_named_resources_only_one_way() {
        let mut wide = ProjectPolicy::default();
        grant_connection(&mut wide, &key(ANY_RESOURCE, "sqlite-abc123#aaaa"));
        assert!(is_connection_granted(
            &wide,
            &key("orders", "sqlite-abc123#aaaa")
        ));
        assert!(is_connection_granted(
            &wide,
            &key(ANY_RESOURCE, "sqlite-abc123#aaaa")
        ));

        let mut narrow = ProjectPolicy::default();
        grant_connection(&mut narrow, &key("orders", "sqlite-abc123#aaaa"));
        assert!(!is_connection_granted(
            &narrow,
            &key(ANY_RESOURCE, "sqlite-abc123#aaaa")
        ));
    }

    #[test]
    fn revoke_connection_ignores_the_fingerprint_it_was_granted_with() {
        let mut policy = ProjectPolicy::default();
        grant_connection(&mut policy, &key("orders", "sqlite-abc123#aaaa"));
        assert!(revoke_connection(
            &mut policy,
            "sqlite-abc123",
            "orders",
            PolicyAction::Read
        ));
        assert!(!is_connection_granted(
            &policy,
            &key("orders", "sqlite-abc123#aaaa")
        ));
        assert!(!revoke_connection(
            &mut policy,
            "sqlite-abc123",
            "orders",
            PolicyAction::Read
        ));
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
}
