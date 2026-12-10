use ledger_agent_tools::tools::PreparedCall;
use ledger_db::PermanentGrant;
use ledger_settings::policy;
use ledger_types::policy::ConnectionKey;

pub(super) fn connection_key(prepared: &PreparedCall) -> Option<ConnectionKey> {
    prepared.policy.as_ref().map(|scope| ConnectionKey {
        connection_id: scope.connection_id.clone(),
        resource: scope.resource.clone(),
        action: scope.action,
        fingerprint: scope.fingerprint.clone(),
    })
}

/// Constructs the permanent grant approved for this call. Persistence is
/// deferred to the transaction that commits the tool result and its audit.
pub(super) fn permanent_grant(
    prepared: &PreparedCall,
    key: Option<&ConnectionKey>,
) -> PermanentGrant {
    match key {
        Some(key) => PermanentGrant::Connection(policy::connection_grant_record(key)),
        None => PermanentGrant::Tool(policy::grant_record(
            &prepared.tool,
            &prepared.target,
            prepared.category,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_agent_tools::tools::PolicyScope;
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
    fn a_permanent_connection_approval_constructs_a_connection_grant() {
        let prepared = prepared("connection.extract", Some(scope()));
        let key = connection_key(&prepared);
        let PermanentGrant::Connection(grant) = permanent_grant(&prepared, key.as_ref()) else {
            panic!("expected connection grant");
        };
        assert_eq!(grant.connection_id, "sqlite-abc123");
        assert_eq!(grant.resource, "orders");
        assert_eq!(grant.action, PolicyAction::Read);
        assert_eq!(grant.fingerprint, "sqlite-abc123#abcd");
    }

    #[test]
    fn a_permanent_approval_without_a_connection_constructs_a_tool_grant() {
        let prepared = prepared("http.fetch", None);
        let PermanentGrant::Tool(grant) = permanent_grant(&prepared, None) else {
            panic!("expected tool grant");
        };
        assert_eq!(grant.tool, "http.fetch");
        assert_eq!(grant.target, "sqlite-abc123#abcd");
        assert_eq!(grant.category, ToolCategory::InboundRead);
    }
}
