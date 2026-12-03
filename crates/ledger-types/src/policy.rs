//! Pure policy grant predicates and the connection-grant key.
//!
//! These functions take `&ProjectPolicy` / `&mut ProjectPolicy` and return
//! a bool describing whether a grant exists / was revoked. They do not read
//! or write the workspace file and do not call `store::now()`. The IO layer
//! (`ledger_workspace::policy`) owns file load/save and the grant
//! helpers that need `store::now()`.

use crate::settings::{PolicyAction, ProjectPolicy, ANY_RESOURCE};
use crate::tools::ToolCategory;

#[cfg(test)]
use crate::settings::ConnectionGrant;

/// The binding used by connection tools (ADR-011 decision five).
#[derive(Debug, Clone)]
pub struct ConnectionKey {
    pub connection_id: String,
    pub resource: String,
    pub action: PolicyAction,
    pub fingerprint: String,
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
    use crate::PolicyGrant;

    fn key(resource: &str, fingerprint: &str) -> ConnectionKey {
        ConnectionKey {
            connection_id: String::from("sqlite-abc123"),
            resource: resource.to_string(),
            action: PolicyAction::Read,
            fingerprint: fingerprint.to_string(),
        }
    }

    #[test]
    fn grants_match_the_full_triple_and_revoke_removes_them() {
        let mut policy = ProjectPolicy::default();
        assert!(!is_granted(
            &policy,
            "connection.preview",
            "erp",
            ToolCategory::InboundRead
        ));

        // Push manually because `grant` (which uses store::now) lives in orchestration.
        policy.grants.push(PolicyGrant {
            tool: "connection.preview".into(),
            target: "erp".into(),
            category: ToolCategory::InboundRead,
            created_at: String::from("2026-01-01T00:00:00Z"),
        });

        assert!(is_granted(
            &policy,
            "connection.preview",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(!is_granted(
            &policy,
            "connection.preview",
            "other",
            ToolCategory::InboundRead
        ));

        assert!(revoke(
            &mut policy,
            "connection.preview",
            "erp",
            ToolCategory::InboundRead
        ));
        assert!(!is_granted(
            &policy,
            "connection.preview",
            "erp",
            ToolCategory::InboundRead
        ));
    }

    #[test]
    fn connection_grants_bind_resource_action_and_fingerprint() {
        let mut policy = ProjectPolicy::default();
        let orders = key("orders", "sqlite-abc123#aaaa");

        // Push manually (grant_connection needs store::now).
        policy.connection_grants.push(ConnectionGrant {
            connection_id: orders.connection_id.clone(),
            resource: orders.resource.clone(),
            action: orders.action,
            fingerprint: orders.fingerprint.clone(),
            created_at: String::from("2026-01-01T00:00:00Z"),
        });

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
        wide.connection_grants.push(ConnectionGrant {
            connection_id: "sqlite-abc123".into(),
            resource: ANY_RESOURCE.into(),
            action: PolicyAction::Read,
            fingerprint: "sqlite-abc123#aaaa".into(),
            created_at: String::from("2026-01-01T00:00:00Z"),
        });
        assert!(is_connection_granted(
            &wide,
            &key("orders", "sqlite-abc123#aaaa")
        ));
        assert!(is_connection_granted(
            &wide,
            &key(ANY_RESOURCE, "sqlite-abc123#aaaa")
        ));

        let mut narrow = ProjectPolicy::default();
        narrow.connection_grants.push(ConnectionGrant {
            connection_id: "sqlite-abc123".into(),
            resource: "orders".into(),
            action: PolicyAction::Read,
            fingerprint: "sqlite-abc123#aaaa".into(),
            created_at: String::from("2026-01-01T00:00:00Z"),
        });
        assert!(!is_connection_granted(
            &narrow,
            &key(ANY_RESOURCE, "sqlite-abc123#aaaa")
        ));
    }

    #[test]
    fn revoke_connection_ignores_the_fingerprint_it_was_granted_with() {
        let mut policy = ProjectPolicy::default();
        policy.connection_grants.push(ConnectionGrant {
            connection_id: "sqlite-abc123".into(),
            resource: "orders".into(),
            action: PolicyAction::Read,
            fingerprint: "sqlite-abc123#aaaa".into(),
            created_at: String::from("2026-01-01T00:00:00Z"),
        });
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
}
