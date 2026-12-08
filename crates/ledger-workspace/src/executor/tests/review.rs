use super::*;
use crate::transform_runner::{
    TransformRunError, TransformRunOutcome, TransformRunRequest, TransformRunner,
};
use ledger_types::{
    ConnectorSource, DatasetRef, ExecutionMode, ExtractNodeConfig, GraphEdge, GraphNode, InputPort,
    LoadNodeConfig, OutputPort, TaskGraph, TransformNodeConfig, TransformSpec, WriteStrategy,
};
use std::path::Path;

/// Writes a parquet file through the shared parquet IO.
fn write_test_parquet(
    path: &Path,
    columns: &[ledger_types::ColumnSchema],
    rows: &[Vec<Option<ledger_types::ScalarValue>>],
) -> Result<(), TransformRunError> {
    let batch = ledger_parquet_io::record_batch(columns, rows)
        .map_err(|e| TransformRunError::new(e.to_string()))?;
    let mut sink = ledger_parquet_io::BatchSink::create(path, columns)
        .map_err(|e| TransformRunError::new(e.to_string()))?;
    sink.write(&batch)
        .map_err(|e| TransformRunError::new(e.to_string()))?;
    sink.finish()
        .map_err(|e| TransformRunError::new(e.to_string()))?;
    Ok(())
}

/// Transform runner for the review-path integration test: writes two
/// result rows and positional evidence, so the host derives row ids.
struct ReviewRunner;

#[async_trait::async_trait]
impl TransformRunner for ReviewRunner {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        use ledger_types::{ColumnSchema, LogicalType, ScalarValue};
        let columns = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("name"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
            ],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String(String::from("b"))),
            ],
        ];
        write_test_parquet(&request.output_path, &columns, &rows)?;

        let evidence_columns = vec![ColumnSchema {
            name: String::from("reason"),
            logical_type: LogicalType::String,
            nullable: false,
        }];
        let evidence_rows = vec![
            vec![Some(ScalarValue::String(String::from("duplicate")))],
            vec![Some(ScalarValue::String(String::from("duplicate")))],
        ];
        write_test_parquet(
            &request.work_dir.join("evidence.parquet"),
            &evidence_columns,
            &evidence_rows,
        )?;
        Ok(TransformRunOutcome {
            exit_code: Some(0),
            timed_out: false,
            stderr_tail: String::new(),
        })
    }
}

/// Seeds both the sqlite deliver connection and the MCP extract connection
/// (plus its catalog) in one settings file.
fn seed_review_connections(project_dir: &Path) {
    use ledger_types::{
        Catalog, Connection, ConnectionKind, ConnectionTransport, Resource, ResourceKind,
    };
    let mut file = crate::config::ConnectionsFile::default();
    file.connections.push(Connection {
        connection_id: String::from("conn"),
        label: String::from("sqlite"),
        kind: ConnectionKind::Sqlite,
        endpoint: String::from(":memory:"),
        credential_ref: String::new(),
        transport: Default::default(),
    });
    file.connections.push(Connection {
        connection_id: String::from("snow-review"),
        label: String::from("snowflake-mcp"),
        kind: ConnectionKind::Mcp,
        endpoint: String::new(),
        credential_ref: String::new(),
        transport: ConnectionTransport::Mcp {
            url: String::from("https://snowflake.example.invalid/mcp"),
        },
    });
    crate::config::save_connections(project_dir, &file).expect("save connections");

    let catalog = Catalog {
        connection_id: String::from("snow-review"),
        resources: vec![Resource {
            resource: String::from("sql_exec_tool_review"),
            kind: ResourceKind::Table,
            write_mode: ledger_types::WriteMode::Replace,
            schema: None,
            primary_key: Vec::new(),
        }],
        discovered_at: String::from("2026-12-01T00:00:00Z"),
        fingerprint: String::from("mcp-fingerprint"),
    };
    let path =
        ledger_connector_client::catalog_file(project_dir, "snow-review").expect("catalog path");
    std::fs::create_dir_all(path.parent().expect("catalog dir")).expect("catalog dir");
    std::fs::write(&path, serde_json::to_vec(&catalog).expect("catalog json"))
        .expect("write catalog");
}

/// ADR-038 phase one: E → T (declared, requires_review) → review gate → L.
///
/// The first preview runs the producers, registers the transform product,
/// and the review gate blocks the sink. After every row is accepted a
/// resumed preview measures the accepted subset without re-running the
/// producers, and the execute pass writes exactly those rows.
#[tokio::test]
async fn declared_reviewable_transform_blocks_then_delivers_after_review() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run_with_status(project_dir, "run-review-1", "awaiting_confirmation").await;
    seed_review_connections(project_dir);

    let graph = TaskGraph {
        nodes: vec![
            GraphNode::Extract(ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::Mcp {
                    connection_id: String::from("snow-review"),
                    tool: String::from("sql_exec_tool_review"),
                    arguments: serde_json::json!({ "sql": "SELECT id FROM orders" }),
                },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-1"),
                inputs: Vec::new(),
                transform: TransformSpec::PythonScript {
                    script: String::from("raise SystemExit('runner is mocked')"),
                },
                requires_review: true,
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
                delivery: ledger_types::DeliverPlan {
                    connection_id: String::from("conn"),
                    target_table: String::from("public.customers"),
                    strategy: WriteStrategy::UpdateListed,
                    match_keys: vec![String::from("id")],
                    column_map: vec![ledger_types::DeliverColumnMap {
                        source: String::from("id"),
                        target: String::from("id"),
                    }],
                },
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

    let extract = McpExtractStub::default();
    // The extract stub and the deliver stub are separate traits; the graph
    // needs both. Use an adapter that serves MCP extract and deliver.
    let combined = CombinedStub {
        extract,
        deliver: DeliverStub,
    };
    let preview = preview_graph(
        &combined,
        project_dir,
        &ReviewRunner,
        &graph,
        "run-review-1",
        None,
    )
    .await
    .expect("first preview");
    assert_eq!(preview.state.completed_nodes.len(), 2);
    let transform_id = preview
        .state
        .node_outputs
        .iter()
        .find_map(|output| match &output.dataset {
            DatasetRef::TransformResult { transform_id, .. } => Some(transform_id.clone()),
            _ => None,
        })
        .expect("transform product registered");
    assert_eq!(preview.sinks.len(), 1);
    assert!(
        preview.sinks[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("awaiting review"),
        "the gate must block the sink: {:?}",
        preview.sinks[0].error
    );

    // Accept every row the host derived.
    let result_path =
        crate::dataset::resolve_dataset_ref(project_dir, &preview.state.node_outputs[1].dataset)
            .expect("resolve transform product");
    let (columns, rows) = ledger_parquet_io::read_table(&result_path).expect("read result");
    let id_index = columns
        .iter()
        .position(|column| column.name == ledger_types::REVIEW_ROW_ID_COLUMN)
        .expect("derived row ids");
    let ids: Vec<String> = rows
        .iter()
        .filter_map(|row| match row.get(id_index) {
            Some(Some(ledger_types::ScalarValue::String(id))) => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);
    crate::transform::apply_entry_action(
        project_dir,
        &transform_id,
        &ids,
        ledger_types::EntryAction::Review(ledger_types::ReviewAction::Accept),
        Some("reviewed"),
    )
    .expect("accept rows");

    // Retry preview: producers are reused, the gate clears, the sink is
    // measured against the accepted subset.
    let retry = preview_graph(
        &combined,
        project_dir,
        &ReviewRunner,
        &graph,
        "run-review-1",
        Some(preview.state),
    )
    .await
    .expect("retry preview");
    assert!(retry.sinks[0].error.is_none(), "{:?}", retry.sinks[0].error);
    assert_eq!(
        retry.sinks[0]
            .impact
            .as_ref()
            .expect("measured")
            .inserted_rows,
        Some(42)
    );

    let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
    assert!(ledger_db::approve_deliverable(
        &pool,
        "run-review-1",
        "load-1",
        &serde_json::to_value(&retry.sinks[0].plan).expect("plan json"),
        &serde_json::to_value(retry.sinks[0].impact.as_ref().expect("impact"))
            .expect("impact json"),
    )
    .await
    .expect("approve sink"));

    let state = execute_graph(
        &combined,
        project_dir,
        &ReviewRunner,
        &graph,
        ExecutionMode::Full,
        "run-review-1",
        Some(retry.state),
    )
    .await
    .expect("execute approved sink");
    assert_eq!(
        state.completed_nodes,
        vec![
            String::from("extract-1"),
            String::from("transform-1"),
            String::from("load-1")
        ]
    );
    let sink = ledger_db::get_deliverable(&pool, "run-review-1", "load-1")
        .await
        .expect("read sink")
        .expect("sink present");
    assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED);
    assert_eq!(sink.second_gate_passed, Some(true));

    // The delivered file is the accepted subset without review columns.
    let rows_path = sink.rows_path.expect("rows path recorded");
    let (delivered_columns, delivered_rows) =
        ledger_parquet_io::read_table(&project_dir.join(&rows_path)).expect("read delivered");
    assert_eq!(delivered_rows.len(), 2);
    assert!(delivered_columns.iter().all(|column| {
        column.name != ledger_types::REVIEW_ROW_ID_COLUMN
            && column.name != ledger_types::REVIEW_STATUS_COLUMN
    }));
}

/// Serves MCP extract (from [`McpExtractStub`]) and deliver (from
/// [`DeliverStub`]) for the end-to-end review test.
struct CombinedStub {
    extract: McpExtractStub,
    deliver: DeliverStub,
}

#[async_trait::async_trait]
impl ConnectorClient for CombinedStub {
    fn health(&self) -> ledger_connector_client::HostHealth {
        let mut health = self.extract.health();
        health
            .connection_kinds
            .push(ledger_types::ConnectionKind::Sqlite);
        health
    }
    async fn discover(
        &self,
        connection: &ledger_types::Connection,
        secret: &str,
    ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
        self.extract.discover(connection, secret).await
    }
    async fn extract(
        &self,
        request: &ledger_connector_protocol::ExtractRequest,
    ) -> Result<
        ledger_connector_protocol::ExtractResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        self.extract.extract(request).await
    }
    async fn query(
        &self,
        request: &ledger_connector_protocol::QueryRequest,
    ) -> Result<
        ledger_connector_protocol::QueryResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        self.deliver.query(request).await
    }
    async fn call_tool(
        &self,
        request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<
        ledger_connector_protocol::CallToolResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        self.deliver.call_tool(request).await
    }
    async fn deliver(
        &self,
        request: &ledger_connector_protocol::DeliverRequest,
    ) -> Result<
        ledger_connector_protocol::DeliverResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        self.deliver.deliver(request).await
    }
}
