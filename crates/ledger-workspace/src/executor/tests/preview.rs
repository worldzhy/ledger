use super::*;
use ledger_types::{
    DatasetRef, ExecutionMode, GraphEdge, GraphNode, InputPort, LoadNodeConfig, OutputPort,
    TaskGraph, TransformInput, TransformNodeConfig, TransformSpec, WriteStrategy,
};

/// The whole point of preview → execute: the previewed rows are the rows
/// the second gate re-measures, so the write is not blocked.
///
/// The upstream transform runs for real during preview (SQL over a real
/// parquet, output under `tmp/dag/<run>`). Execute then resumes from the
/// recorded output instead of re-running it, so both dry runs see the same
/// file.
#[tokio::test]
async fn preview_then_execute_reuses_rows_and_passes_second_gate() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run_with_status(project_dir, "run-preview-1", "awaiting_confirmation").await;
    seed_connection(project_dir);

    // A real one-row parquet stands in for the extracted input.
    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id, 'a' AS name) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

    // The agent embeds the historical output location in its SQL; the
    // executor translates that literal away and actually writes into the
    // per-node work dir, so the on-disk output lands one level deeper.
    let output_path = project_dir
        .join("tmp")
        .join("dag")
        .join("run-preview-1")
        .join("transform-1.parquet");
    let expected_output = project_dir
        .join("tmp")
        .join("dag")
        .join("run-preview-1")
        .join("transform-1")
        .join("output.parquet");
    let plan = ledger_types::DeliverPlan {
        connection_id: String::from("conn"),
        target_table: String::from("public.customers"),
        strategy: WriteStrategy::UpdateListed,
        match_keys: vec![String::from("id")],
        column_map: vec![ledger_types::DeliverColumnMap {
            source: String::from("name"),
            target: String::from("name"),
        }],
    };
    let graph = TaskGraph {
        nodes: vec![
            project_file_extract("extract-1", "input.parquet", &sha256),
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-1"),
                inputs: vec![TransformInput {
                    table: DatasetRef::ProjectFile {
                        path: String::from("input.parquet"),
                        sha256: sha256.clone(),
                    },
                    alias: None,
                }],
                transform: TransformSpec::Sql {
                    query: format!(
                        "COPY (SELECT * FROM read_parquet('{}')) TO '{}' (FORMAT PARQUET)",
                        input_path.display(),
                        output_path.display()
                    ),
                },
                requires_review: false,
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
            GraphNode::Load(LoadNodeConfig {
                id: String::from("load-1"),
                input: InputPort::Upstream {
                    from_node: String::from("transform-1"),
                },
                delivery: plan.clone(),
            }),
        ],
        edges: vec![
            GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-1"),
            },
            GraphEdge {
                from_node: String::from("transform-1"),
                to_node: String::from("load-1"),
            },
        ],
    };

    let client = DeliverStub;
    let preview = preview_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        "run-preview-1",
        None,
    )
    .await
    .expect("preview");
    assert_eq!(preview.sinks.len(), 1);
    let sink = &preview.sinks[0];
    assert_eq!(sink.node_id, "load-1");
    assert_eq!(
        sink.impact.as_ref().expect("measured").inserted_rows,
        Some(42)
    );
    assert_eq!(
        preview.state.completed_nodes,
        vec![String::from("extract-1"), String::from("transform-1")]
    );
    assert!(
        expected_output.is_file(),
        "transform output written during preview"
    );
    assert_eq!(preview.state.node_outputs.len(), 2);
    assert_eq!(preview.state.node_outputs[0].node_id, "extract-1");
    assert_eq!(preview.state.node_outputs[1].node_id, "transform-1");
    assert!(matches!(
        preview.state.node_outputs[1].dataset,
        DatasetRef::TransformResult { .. }
    ));

    // What `task_run_approve` persists as this sink's approval basis.
    let pool = ledger_db::open(project_dir)
        .await
        .expect("reopen ledger.db");
    let approved = ledger_db::approve_deliverable(
        &pool,
        "run-preview-1",
        "load-1",
        &serde_json::to_value(&plan).expect("plan json"),
        &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
    )
    .await
    .expect("persist approval");
    assert!(approved, "the measured sink is awaiting confirmation");

    let state = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-preview-1",
        Some(preview.state),
    )
    .await
    .expect("execute resumes at the load node and passes the second gate");
    assert_eq!(
        state.completed_nodes,
        vec![
            String::from("extract-1"),
            String::from("transform-1"),
            String::from("load-1")
        ]
    );

    let sink = ledger_db::get_deliverable(&pool, "run-preview-1", "load-1")
        .await
        .expect("read sink")
        .expect("sink present");
    assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED);
    assert_eq!(sink.second_gate_passed, Some(true));
    assert_eq!(sink.written_rows, Some(42));
}

/// Deliver stub whose dry run fails for the listed target tables, and which
/// records every table it was asked to measure.
struct SinkStub {
    failing: std::sync::Mutex<Vec<String>>,
    dry_runs: std::sync::Mutex<Vec<String>>,
}

impl SinkStub {
    fn new(failing: &[&str]) -> Self {
        Self {
            failing: std::sync::Mutex::new(failing.iter().map(|t| t.to_string()).collect()),
            dry_runs: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn dry_run_targets(&self) -> Vec<String> {
        self.dry_runs.lock().expect("dry runs").clone()
    }
}

#[async_trait::async_trait]
impl ConnectorClient for SinkStub {
    fn health(&self) -> ledger_connector_client::HostHealth {
        ledger_connector_client::HostHealth {
            protocol_version: 1,
            connection_kinds: vec![ledger_types::ConnectionKind::Sqlite],
        }
    }
    async fn discover(
        &self,
        _: &ledger_types::Connection,
        _: &str,
    ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
        Err(stub_error())
    }
    async fn extract(
        &self,
        _: &ledger_connector_protocol::ExtractRequest,
    ) -> Result<
        ledger_connector_protocol::ExtractResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        Err(stub_error())
    }
    async fn query(
        &self,
        _: &ledger_connector_protocol::QueryRequest,
    ) -> Result<
        ledger_connector_protocol::QueryResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        Ok(ledger_connector_protocol::QueryResponse::Preview {
            columns: vec![],
            row_count: 42,
            bytes: 0,
            truncated: false,
            sha256: String::new(),
        })
    }
    async fn call_tool(
        &self,
        _: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<
        ledger_connector_protocol::CallToolResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        Err(stub_error())
    }
    async fn deliver(
        &self,
        request: &ledger_connector_protocol::DeliverRequest,
    ) -> Result<
        ledger_connector_protocol::DeliverResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        use ledger_connector_protocol::{DeliverMode, DeliverResponse};
        let table = request.plan.target_table.clone();
        if request.mode == DeliverMode::DryRun {
            self.dry_runs.lock().expect("dry runs").push(table.clone());
            if self.failing.lock().expect("failing").contains(&table) {
                return Err(ledger_connector_client::ConnectorClientError::Coded {
                    code: ledger_error_codes::ErrorCode::InvalidRequest,
                    message: format!("cannot preview {table}"),
                });
            }
        }
        Ok(match request.mode {
            DeliverMode::DryRun => DeliverResponse {
                mode: DeliverMode::DryRun,
                affected_rows: 42,
                written_rows: 0,
                inserted_rows: Some(42),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                backup_id: None,
            },
            DeliverMode::Execute => DeliverResponse {
                mode: DeliverMode::Execute,
                affected_rows: 42,
                written_rows: 42,
                inserted_rows: Some(42),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                backup_id: None,
            },
        })
    }
}

/// A run is the whole graph: every load node is its own sink. A failing dry
/// run must not discard the sink that measured, and re-previewing must
/// measure only the failed one.
#[tokio::test]
async fn preview_measures_each_sink_and_retries_only_the_failed_one() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run_with_status(project_dir, "run-sinks-1", "awaiting_confirmation").await;
    seed_connection(project_dir);

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

    let load = |id: &str, table: &str| LoadNodeConfig {
        id: String::from(id),
        input: InputPort::Dataset {
            dataset: DatasetRef::ProjectFile {
                path: String::from("input.parquet"),
                sha256: sha256.clone(),
            },
        },
        delivery: ledger_types::DeliverPlan {
            connection_id: String::from("conn"),
            target_table: String::from(table),
            strategy: WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![ledger_types::DeliverColumnMap {
                source: String::from("id"),
                target: String::from("id"),
            }],
        },
    };
    let graph = TaskGraph {
        nodes: vec![
            GraphNode::Load(load("load-good", "public.good")),
            GraphNode::Load(load("load-bad", "public.bad")),
        ],
        edges: Vec::new(),
    };

    let client = SinkStub::new(&["public.bad"]);
    let preview = preview_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        "run-sinks-1",
        None,
    )
    .await
    .expect("preview");
    assert_eq!(preview.sinks.len(), 2);
    assert_eq!(
        preview.sinks[0]
            .impact
            .as_ref()
            .expect("measured")
            .inserted_rows,
        Some(42)
    );
    assert!(
        preview.sinks[1].error.is_some(),
        "the bad sink reports its failure"
    );
    assert_eq!(preview.state.failed_nodes, vec![String::from("load-bad")]);
    assert_eq!(client.dry_run_targets(), vec!["public.good", "public.bad"]);

    let pool = ledger_db::open(project_dir)
        .await
        .expect("reopen ledger.db");
    let good = ledger_db::get_deliverable(&pool, "run-sinks-1", "load-good")
        .await
        .expect("read sink")
        .expect("sink row");
    assert_eq!(good.status, ledger_db::DELIVERABLE_AWAITING);

    // Retry: the sink that measured keeps its result, only the failed one is
    // measured again.
    let client = SinkStub::new(&["public.bad"]);
    let retry = preview_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        "run-sinks-1",
        Some(preview.state),
    )
    .await
    .expect("retry preview");
    assert_eq!(
        retry.sinks[0].impact.as_ref().expect("kept").inserted_rows,
        Some(42)
    );
    assert_eq!(
        client.dry_run_targets(),
        vec!["public.bad"],
        "the good sink is not re-measured"
    );

    // Once the dry run passes, both sinks can be approved and written.
    let client = SinkStub::new(&[]);
    let measured = preview_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        "run-sinks-1",
        Some(retry.state),
    )
    .await
    .expect("preview");
    assert!(measured.sinks.iter().all(|sink| sink.error.is_none()));
    for sink in &measured.sinks {
        let approved = ledger_db::approve_deliverable(
            &pool,
            "run-sinks-1",
            &sink.node_id,
            &serde_json::to_value(&sink.plan).expect("plan json"),
            &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
        )
        .await
        .expect("approve sink");
        assert!(approved, "{} was waiting for approval", sink.node_id);
    }

    let state = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-sinks-1",
        Some(measured.state),
    )
    .await
    .expect("execute every approved sink");
    assert_eq!(state.completed_nodes.len(), 2);
    for node_id in ["load-good", "load-bad"] {
        let sink = ledger_db::get_deliverable(&pool, "run-sinks-1", node_id)
            .await
            .expect("read sink")
            .expect("sink row");
        assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED, "{node_id}");
        assert_eq!(sink.written_rows, Some(42), "{node_id}");
    }
}

/// A workspace file can flow straight from Extract to Load without a
/// synthetic Transform node.
#[tokio::test]
async fn local_extract_can_feed_load_directly() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run_with_status(project_dir, "run-local-load", "awaiting_confirmation").await;
    seed_connection(project_dir);

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));
    let graph = TaskGraph {
        nodes: vec![
            project_file_extract("extract-local", "input.parquet", &sha256),
            GraphNode::Load(LoadNodeConfig {
                id: String::from("load-local"),
                input: InputPort::Upstream {
                    from_node: String::from("extract-local"),
                },
                delivery: ledger_types::DeliverPlan {
                    connection_id: String::from("conn"),
                    target_table: String::from("public.local"),
                    strategy: WriteStrategy::UpdateListed,
                    match_keys: vec![String::from("id")],
                    column_map: vec![ledger_types::DeliverColumnMap {
                        source: String::from("id"),
                        target: String::from("id"),
                    }],
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-local"),
            to_node: String::from("load-local"),
        }],
    };

    let client = SinkStub::new(&[]);
    let preview = preview_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        "run-local-load",
        None,
    )
    .await
    .expect("preview local Extract to Load");
    assert_eq!(
        preview.state.completed_nodes,
        vec![String::from("extract-local")]
    );
    assert_eq!(preview.sinks.len(), 1);
    assert!(preview.sinks[0].error.is_none());

    let pool = ledger_db::open(project_dir)
        .await
        .expect("reopen ledger.db");
    let sink = &preview.sinks[0];
    assert!(ledger_db::approve_deliverable(
        &pool,
        "run-local-load",
        "load-local",
        &serde_json::to_value(&sink.plan).expect("plan json"),
        &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
    )
    .await
    .expect("approve local load"));

    let state = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-local-load",
        Some(preview.state),
    )
    .await
    .expect("execute local Extract to Load");
    assert_eq!(
        state.completed_nodes,
        vec![String::from("extract-local"), String::from("load-local")]
    );
    let delivered = ledger_db::get_deliverable(&pool, "run-local-load", "load-local")
        .await
        .expect("read local load")
        .expect("local load present");
    assert_eq!(delivered.status, ledger_db::DELIVERABLE_COMPLETED);
    assert_eq!(delivered.written_rows, Some(42));
}
