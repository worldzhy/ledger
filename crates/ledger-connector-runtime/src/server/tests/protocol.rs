use super::*;

#[tokio::test]
async fn health_reports_the_protocol_version_and_registered_kinds() {
    let response = handle(&line(Request::Health), &registry()).await;
    let health = health_body(&response);
    assert_eq!(health.protocol_version, PROTOCOL_VERSION);
    assert_eq!(health.connection_kinds, vec![ConnectionKind::Sqlite]);
}

#[tokio::test]
async fn a_version_mismatch_is_rejected_and_echoes_the_request_id() {
    let mut envelope = RequestEnvelope::new("req-1", Request::Health);
    envelope.version = PROTOCOL_VERSION + 1;
    let response = handle(
        &serde_json::to_string(&envelope).expect("line"),
        &registry(),
    )
    .await;
    assert_eq!(response.request_id(), Some("req-1"));
    assert_eq!(error_code(&response), ErrorCode::VersionUnsupported);
}

#[tokio::test]
async fn malformed_lines_and_unknown_commands_report_invalid_request() {
    let response = handle("{ not json", &registry()).await;
    assert_eq!(response.request_id(), None);
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);

    let unknown = json!({
        "version": PROTOCOL_VERSION,
        "requestId": "req-2",
        "command": "fetch",
        "payload": {}
    });
    let response = handle(&unknown.to_string(), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn discover_without_a_registered_connector_reports_unavailable() {
    let request = Request::Discover(ledger_connector_protocol::DiscoverRequest {
        connection: Connection {
            kind: ConnectionKind::Postgres,
            ..connection()
        },
        auth: Value::Null,
    });
    let response = handle(&line(request), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::ConnectorUnavailable);
}

#[test]
fn a_registry_rejects_an_empty_or_ambiguous_registration() {
    assert!(Registry::new(Vec::new()).is_none());
    assert!(Registry::new(vec![Arc::new(FixtureConnector), Arc::new(FixtureConnector)]).is_none());
}

#[tokio::test]
async fn health_lists_kinds_in_declaration_order() {
    let registry = Registry::new(vec![
        Arc::new(KindConnector(ConnectionKind::Sqlite)),
        Arc::new(KindConnector(ConnectionKind::Postgres)),
    ])
    .expect("registry");
    let response = handle(&line(Request::Health), &registry).await;
    assert_eq!(
        health_body(&response).connection_kinds,
        vec![ConnectionKind::Postgres, ConnectionKind::Sqlite]
    );
}

#[tokio::test]
async fn a_call_tool_stamped_analysis_is_rejected_as_invalid() {
    // ADR-028: call_tool is an outward action; the host must fail-closed any
    // pass that arrives stamped Analysis, mirroring the apply branch.
    let request = Request::CallTool(ledger_connector_protocol::CallToolRequest {
        connection: connection(),
        auth: Value::Null,
        name: String::from("post_message"),
        arguments: json!({ "channel": "#general" }),
        activity_kind: ledger_types::ActivityKind::Analysis,
    });
    let response = handle(&line(request), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
}
