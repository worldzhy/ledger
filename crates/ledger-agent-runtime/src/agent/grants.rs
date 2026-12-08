use ledger_agent_tools::tools::PreparedCall;
use ledger_types::policy::ConnectionKey;
use ledger_types::ProjectPolicy;
use ledger_workspace::policy;

pub(super) fn connection_key(prepared: &PreparedCall) -> Option<ConnectionKey> {
    prepared.policy.as_ref().map(|scope| ConnectionKey {
        connection_id: scope.connection_id.clone(),
        resource: scope.resource.clone(),
        action: scope.action,
        fingerprint: scope.fingerprint.clone(),
    })
}

/// Adds the permanent grant matching the approved call. Connection tools are
/// granted per (connection, resource, action); everything else keeps the
/// legacy tool triple (ADR-007, ADR-011).
pub(super) fn remember(
    project_policy: &mut ProjectPolicy,
    prepared: &PreparedCall,
    key: Option<&ConnectionKey>,
) -> bool {
    match key {
        Some(key) => policy::grant_connection(project_policy, key),
        None => policy::grant(
            project_policy,
            &prepared.tool,
            &prepared.target,
            prepared.category,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_agent_tools::tools::PolicyScope;
    use ledger_types::policy::{is_connection_granted, is_granted};
    use ledger_types::{PolicyAction, ToolCategory};

    fn prepared(tool: &str, scope: Option<PolicyScope>) -> PreparedCall {
        PreparedCall {
            tool: tool.to_string(),
            target: String::from("sqlite-abc123#abcd"),
            category: ToolCategory::InboundRead,
            summary: String::new(),
            impact: String::new(),
            reversible: true,
            fields: Vec::new(),
            permanent_allowed: true,
            request_hash: String::new(),
            policy: scope,
        }
    }

    fn scope() -> PolicyScope {
        PolicyScope {
            connection_id: String::from("sqlite-abc123"),
            resource: String::from("orders"),
            action: PolicyAction::Read,
            fingerprint: String::from("sqlite-abc123#abcd"),
        }
    }

    #[test]
    fn a_permanent_connection_approval_writes_a_connection_grant() {
        let mut project_policy = ProjectPolicy::default();
        let prepared = prepared("connection.extract", Some(scope()));
        let key = connection_key(&prepared);
        assert!(remember(&mut project_policy, &prepared, key.as_ref()));
        assert!(project_policy.grants.is_empty());
        assert_eq!(project_policy.connection_grants.len(), 1);
        assert!(is_connection_granted(
            &project_policy,
            key.as_ref().expect("key")
        ));
        assert!(!remember(&mut project_policy, &prepared, key.as_ref()));
    }

    #[test]
    fn a_permanent_approval_without_a_connection_keeps_the_tool_triple() {
        let mut project_policy = ProjectPolicy::default();
        let prepared = prepared("http.fetch", None);
        assert!(remember(&mut project_policy, &prepared, None));
        assert!(project_policy.connection_grants.is_empty());
        assert!(is_granted(
            &project_policy,
            "http.fetch",
            "sqlite-abc123#abcd",
            ToolCategory::InboundRead
        ));
    }
}
