use super::*;
use ledger_connector_client::UnavailableConnectorClient;
use ledger_parquet_catalog as catalog;
use ledger_types::{
    ConnectorSource, DagState, DatasetRef, ExecutionMode, ExtractNodeConfig, GraphNode, NodeOutput,
    OutputPort, TaskGraph,
};
use std::path::Path;

/// An MCP extract node names a connection and one of its data tools; the
/// tool's arguments ride the request and the batch schema comes from the
/// rows the tool returned, since an MCP data tool defines its own shape.
#[tokio::test]
async fn extract_node_runs_an_mcp_tool_and_keeps_its_observed_schema() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-mcp-1").await;
    seed_mcp_connection(project_dir, "snow", "sql_exec_tool");

    let graph = TaskGraph {
        nodes: vec![GraphNode::Extract(ExtractNodeConfig {
            id: String::from("extract-1"),
            connector: ConnectorSource::Mcp {
                connection_id: String::from("snow"),
                tool: String::from("sql_exec_tool"),
                arguments: serde_json::json!({ "sql": "SELECT id FROM orders" }),
            },
            output: OutputPort {
                name: String::from("main"),
                dataset_ref: None,
            },
        })],
        edges: Vec::new(),
    };

    let client = McpExtractStub::default();
    let state = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-mcp-1",
        None,
    )
    .await
    .expect("MCP extract runs");

    assert_eq!(state.completed_nodes, vec![String::from("extract-1")]);
    assert_eq!(state.node_outputs.len(), 1);
    let output_path = catalog::resolve_dataset_ref(project_dir, &state.node_outputs[0].dataset)
        .expect("resolve batch dataset");
    assert!(output_path.is_file(), "the batch parquet must exist");
    {
        let seen = client.arguments.lock().expect("arguments");
        assert_eq!(
            seen.as_ref(),
            Some(&serde_json::json!({ "sql": "SELECT id FROM orders" }))
        );
    }

    let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
    let batches = ledger_db::list_extractions(&pool, Some("snow"), Some("sql_exec_tool"), 10)
        .await
        .expect("list extractions");
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].task_run_id.as_deref(), Some("run-mcp-1"));
}

/// Seeds an MCP-transport connection plus the catalog its discover would
/// have written: one data tool with no declared schema.
fn seed_mcp_connection(project_dir: &Path, connection_id: &str, tool: &str) {
    use ledger_types::{Catalog, ConnectionKind, ConnectionTransport, Resource, ResourceKind};

    ledger_settings::config::save_connection(
        project_dir,
        &ledger_types::Connection {
            connection_id: connection_id.to_string(),
            label: String::from("snowflake-mcp"),
            kind: ConnectionKind::Mcp,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: ConnectionTransport::Mcp {
                url: String::from("https://snowflake.example.invalid/mcp"),
            },
        },
    )
    .expect("save connections");

    let catalog = Catalog {
        connection_id: connection_id.to_string(),
        resources: vec![Resource {
            resource: tool.to_string(),
            kind: ResourceKind::Table,
            write_mode: ledger_types::WriteMode::Replace,
            schema: None,
            primary_key: Vec::new(),
        }],
        discovered_at: String::from("2026-12-01T00:00:00Z"),
        fingerprint: String::from("mcp-fingerprint"),
    };
    ledger_settings::catalog::replace(project_dir, &catalog).expect("write catalog");
}

#[tokio::test]
async fn failed_node_is_recorded_in_dag_state() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-fail-1").await;

    let graph = TaskGraph {
        nodes: vec![GraphNode::Extract(ExtractNodeConfig {
            id: String::from("extract-1"),
            connector: ConnectorSource::Connector {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
            },
            output: OutputPort {
                name: String::from("main"),
                dataset_ref: None,
            },
        })],
        edges: Vec::new(),
    };

    let client = UnavailableConnectorClient::new();
    let result = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-fail-1",
        None,
    )
    .await;
    assert!(result.is_err(), "stubbed extract node must fail");

    let pool = ledger_db::open(project_dir).await.expect("reopen");
    let row = ledger_db::get_task_run(&pool, "run-fail-1")
        .await
        .expect("read row")
        .expect("row present");
    let state: DagState =
        serde_json::from_value(row.dag_state.expect("dag_state persisted")).expect("decode");
    assert_eq!(state.failed_nodes, vec![String::from("extract-1")]);
    assert!(state.completed_nodes.is_empty());
    assert!(state.current_node.is_none());
}

#[tokio::test]
async fn resumed_success_clears_failed_node_from_the_final_projection() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-resume-failed").await;
    let contents = b"id,name\n1,Ada\n";
    std::fs::write(project_dir.join("input.csv"), contents).expect("seed import source");
    let sha256 = ledger_types::sha256_hex(contents);
    let graph = TaskGraph {
        nodes: vec![imported_file_extract(
            project_dir,
            "extract-1",
            "input.csv",
            &sha256,
        )],
        edges: Vec::new(),
    };
    let imported_path = project_dir
        .join(".ledger/imports")
        .join(&sha256)
        .join("input.csv");
    std::fs::remove_file(&imported_path).expect("remove imported content");
    let client = UnavailableConnectorClient::new();

    execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-resume-failed",
        None,
    )
    .await
    .expect_err("the missing project file fails the first pass");
    let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
    let failed_row = ledger_db::get_task_run(&pool, "run-resume-failed")
        .await
        .expect("read failed row")
        .expect("row present");
    let failed_state: DagState =
        serde_json::from_value(failed_row.dag_state.expect("failed dag_state persisted"))
            .expect("decode failed state");
    assert_eq!(failed_state.failed_nodes, vec![String::from("extract-1")]);

    std::fs::write(&imported_path, contents).expect("restore imported content");
    let resumed = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-resume-failed",
        Some(failed_state),
    )
    .await
    .expect("the restored project file executes on resume");
    assert_eq!(resumed.completed_nodes, vec![String::from("extract-1")]);
    assert!(resumed.failed_nodes.is_empty());

    let completed_row = ledger_db::get_task_run(&pool, "run-resume-failed")
        .await
        .expect("read completed row")
        .expect("row present");
    let projected: DagState = serde_json::from_value(
        completed_row
            .dag_state
            .expect("completed dag_state persisted"),
    )
    .expect("decode completed state");
    assert_eq!(projected.completed_nodes, vec![String::from("extract-1")]);
    assert!(projected.failed_nodes.is_empty());
    assert!(projected.paused_reason.is_none());
}

/// Regression: a resumed run must reuse the recorded upstream output, not
/// extract again. `UnavailableConnectorClient` cannot serve an extract, so
/// this only passes because the completed node is skipped.
#[tokio::test]
async fn resume_skips_completed_extract_instead_of_re_extracting() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-resume-1").await;

    let graph = TaskGraph {
        nodes: vec![GraphNode::Extract(ExtractNodeConfig {
            id: String::from("extract-1"),
            connector: ConnectorSource::Connector {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
            },
            output: OutputPort {
                name: String::from("main"),
                dataset_ref: None,
            },
        })],
        edges: Vec::new(),
    };
    let resume = DagState {
        mode: ExecutionMode::Full,
        completed_nodes: vec![String::from("extract-1")],
        current_node: None,
        paused_reason: None,
        failed_nodes: Vec::new(),
        node_outputs: vec![NodeOutput {
            node_id: String::from("extract-1"),
            dataset: DatasetRef::ExtractionBatch {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
                extraction_id: String::from("batch-resume-1"),
            },
        }],
    };

    let client = UnavailableConnectorClient::new();
    let state = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-resume-1",
        Some(resume),
    )
    .await
    .expect("resume skips the extract instead of calling the connector");
    assert_eq!(state.completed_nodes, vec![String::from("extract-1")]);
    assert_eq!(state.node_outputs.len(), 1);
}
