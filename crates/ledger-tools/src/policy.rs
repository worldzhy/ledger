use std::path::{Path, PathBuf};

use ledger_core::{PolicyGrant, ProjectPolicy, ToolCategory};

use crate::error::ToolError;
use crate::store;

pub const POLICY_FILE: &str = "policy.json";

pub fn path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(POLICY_FILE)
}

pub fn load(workspace: &Path) -> Result<ProjectPolicy, ToolError> {
    store::read_json(&path(workspace))
}

pub fn save(workspace: &Path, policy: &ProjectPolicy) -> Result<(), ToolError> {
    store::write_json(&path(workspace), policy)
}

/// Binds a permanent grant to the actual destination, so editing a profile's
/// address or DSN invalidates existing approvals instead of inheriting them.
pub fn destination_key(profile: &str, material: &str) -> String {
    let hash = store::sha256_hex(material.as_bytes());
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
        assert_eq!(loaded.version, 1);
    }
}
