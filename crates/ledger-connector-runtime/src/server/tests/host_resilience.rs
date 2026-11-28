use super::*;

#[tokio::test]
async fn a_panicking_connector_answers_internal_and_keeps_the_host_alive() {
    let registry = Registry::new(vec![Arc::new(PanickingConnector)]).expect("registry");
    let response = handle(&named_line("req-health", Request::Health), &registry).await;
    assert!(response.body().is_some());

    let request = Request::Discover(ledger_connector_protocol::DiscoverRequest {
        connection: connection(),
        auth: Value::Null,
    });
    let response = handle(&named_line("req-panic", request), &registry).await;
    assert_eq!(response.request_id(), Some("req-panic"));
    assert_eq!(error_code(&response), ErrorCode::Internal);

    let response = handle(&named_line("req-after", Request::Health), &registry).await;
    assert!(response.body().is_some());
}

#[tokio::test]
async fn a_deadline_drops_the_request_and_its_partial_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let (registry, _permits, _entered) = gated();
    let mut envelope =
        RequestEnvelope::new("req-timeout", Request::Extract(extract_request(&staging)));
    envelope.deadline_ms = Some(20);

    let response = timeout(
        Duration::from_secs(2),
        handle(&serde_json::to_string(&envelope).expect("line"), &registry),
    )
    .await
    .expect("the host must honor its own deadline");
    assert_eq!(error_code(&response), ErrorCode::Timeout);
    assert!(!staging.join("part-0001.parquet").exists());
}

#[tokio::test]
async fn cancel_stops_an_in_flight_extraction_and_removes_its_partial_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    harness
        .send(&named_line(
            "req-extract",
            Request::Extract(extract_request(&staging)),
        ))
        .await;
    timeout(Duration::from_secs(2), entered.recv())
        .await
        .expect("connector entered")
        .expect("entry");
    assert!(staging.join("part-0001.parquet").is_file());

    harness
        .send(&named_line(
            "req-cancel",
            Request::Cancel(ledger_connector_protocol::CancelRequest {
                request_id: String::from("req-extract"),
            }),
        ))
        .await;

    let mut responses = Vec::new();
    for _ in 0..2 {
        responses.push(
            timeout(Duration::from_secs(2), harness.next())
                .await
                .expect("both responses"),
        );
    }
    let cancel = responses
        .iter()
        .find(|response| response.request_id() == Some("req-cancel"))
        .expect("cancel response");
    match cancel.body() {
        Some(Response::Cancel(body)) => assert!(body.cancelled),
        other => panic!("expected a cancel body, got {other:?}"),
    }

    let extract = responses
        .iter()
        .find(|response| response.request_id() == Some("req-extract"))
        .expect("extract response");
    assert_eq!(error_code(extract), ErrorCode::Cancelled);
    assert!(!staging.join("part-0001.parquet").exists());
    permits.add_permits(1);
    harness.close().await;
}

#[tokio::test]
async fn a_second_request_on_the_same_connection_reports_read_busy() {
    let root = tempfile::tempdir().expect("temp");
    let first = root.path().join("first");
    let second = root.path().join("second");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    harness
        .send(&named_line(
            "req-first",
            Request::Extract(extract_request(&first)),
        ))
        .await;
    timeout(Duration::from_secs(2), entered.recv())
        .await
        .expect("connector entered")
        .expect("entry");

    harness
        .send(&named_line(
            "req-second",
            Request::Extract(extract_request(&second)),
        ))
        .await;

    let busy = timeout(Duration::from_secs(2), harness.next())
        .await
        .expect("busy response");
    assert_eq!(busy.request_id(), Some("req-second"));
    assert_eq!(error_code(&busy), ErrorCode::ReadBusy);

    permits.add_permits(1);
    let done = timeout(Duration::from_secs(2), harness.next())
        .await
        .expect("first response");
    assert_eq!(done.request_id(), Some("req-first"));
    harness.close().await;
}
