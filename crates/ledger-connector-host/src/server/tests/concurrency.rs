use super::*;

#[tokio::test]
async fn concurrent_requests_run_at_the_same_time() {
    let root = tempfile::tempdir().expect("temp");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    let mut requests = Vec::new();
    for index in 0..2 {
        let mut request = extract_request(&root.path().join(format!("staging-{index}")));
        request.connection.connection_id = format!("sqlite-{index}");
        request.connection.kind = ConnectionKind::Sqlite;
        requests.push(named_line(
            &format!("req-{index}"),
            Request::Extract(request),
        ));
        harness.send(&requests[index]).await;
    }

    for _ in 0..2 {
        timeout(Duration::from_secs(2), entered.recv())
            .await
            .expect("both requests must reach the connector")
            .expect("entry");
    }
    permits.add_permits(2);
    for _ in 0..2 {
        timeout(Duration::from_secs(2), harness.next())
            .await
            .expect("both responses");
    }
    harness.close().await;
}

#[tokio::test]
async fn serve_answers_one_line_per_request() {
    let input = format!(
        "{}\n{}\n",
        line(Request::Health),
        line(Request::Discover(
            ledger_connector_protocol::DiscoverRequest {
                connection: connection(),
                auth: Value::Null,
            }
        ))
    );
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let mut output = Vec::new();
    let (served, read) = tokio::join!(
        serve(
            tokio::io::BufReader::new(input.as_bytes()),
            server,
            Arc::new(registry())
        ),
        tokio::io::AsyncReadExt::read_to_end(&mut client, &mut output)
    );
    served.expect("serve");
    read.expect("read");
    let lines: Vec<&str> = std::str::from_utf8(&output)
        .expect("utf8")
        .lines()
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().any(|line| line.contains("\"health\"")));
    assert!(lines.iter().any(|line| line.contains("\"discover\"")));
}
