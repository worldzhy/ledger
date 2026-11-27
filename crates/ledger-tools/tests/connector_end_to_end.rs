//! End-to-end acceptance for the data pipeline: the control-plane tools drive
//! the real connector host process against a real SQLite database.
//!
//! The companion binaries must already be built next to the test binary
//! (`cargo build --workspace`), or be pointed at with
//! `LEDGER_CONNECTOR_HOST_BIN` and `LEDGER_QUERY_BIN`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_core::{
    Connection, ConnectionKind, ExtractionStatus, ModelSettings, PreviewKind, ToolResult,
    ToolStatus,
};
use ledger_tools::connector_client::{ConnectorClient, StdioConnectorClient};
use ledger_tools::credentials::MemoryStore;
use ledger_tools::tools::{Registry, ToolContext};
use ledger_tools::{config, dataset, store, workbench};
use serde_json::{json, Value};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::Connection as SqlConnection;

const CONNECTION: &str = "sqlite-e2e";

/// Resolves a companion binary from the override variable, next to the test
/// executable, or from the workspace `target/debug` directory (the test binary
/// lives under `target/debug/build/...`, so the last fallback matters).
fn binary(variable: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(variable) {
        return Some(PathBuf::from(path));
    }
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = Vec::new();
    if let Ok(current) = std::env::current_exe() {
        if let Some(directory) = current.parent() {
            candidates.push(directory.join(&file));
            if let Some(parent) = directory.parent() {
                candidates.push(parent.join(&file));
            }
        }
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(&file),
    );
    candidates.into_iter().find(|candidate| candidate.is_file())
}

async fn seed_database(path: &Path) {
    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    for statement in [
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score REAL)",
        "INSERT INTO items VALUES (1, 'alpha', 1.5), (2, 'beta', 2.5), (3, 'gamma', NULL)",
    ] {
        sqlx::query(statement)
            .execute(&mut admin)
            .await
            .expect("seed database");
    }
    admin.close().await.expect("close admin");
}

fn context(workspace: &Path, dsn: &str) -> ToolContext {
    let artifact_dir = workspace
        .join(".ledger")
        .join("sessions")
        .join("e2e")
        .join("artifacts");
    store::ensure_dir(&artifact_dir).expect("artifact dir");
    ToolContext {
        workspace: workspace.to_path_buf(),
        global_root: workspace.join("global"),
        session_id: String::from("e2e"),
        artifact_dir,
        credentials: Arc::new(MemoryStore::default()),
        http: reqwest::Client::new(),
        model_settings: ModelSettings::default(),
        connections: vec![Connection {
            connection_id: CONNECTION.to_string(),
            label: String::from("e2e"),
            kind: ConnectionKind::Sqlite,
            read_only: true,
            endpoint: dsn.to_string(),
            credential_ref: String::new(),
            transport: Default::default(),
        }],
    }
}

async fn call(
    registry: &Registry,
    ctx: &ToolContext,
    tool: &str,
    args: Value,
    call_id: &str,
) -> ToolResult {
    let plan = registry
        .plan(tool, &args.to_string(), ctx)
        .unwrap_or_else(|error| panic!("{tool} plan failed: {error}"));
    plan.execute(ctx, call_id).await
}

fn text_of(result: &ToolResult) -> Value {
    serde_json::from_str(result.text.as_deref().expect("text")).expect("json text")
}

fn manifest(workspace: &Path, extraction_id: &str) -> ledger_core::ExtractionRecord {
    let directory = dataset::extraction_dir(workspace, CONNECTION, "items", extraction_id)
        .expect("extraction dir");
    dataset::read_extraction_manifest(&directory).expect("manifest")
}

async fn extract(registry: &Registry, ctx: &ToolContext, call_id: &str) -> String {
    let result = call(
        registry,
        ctx,
        "data.extract",
        json!({ "connectionId": CONNECTION, "resource": "items" }),
        call_id,
    )
    .await;
    assert_eq!(
        result.status,
        ToolStatus::Succeeded,
        "{:?}",
        result.error_message
    );
    text_of(&result)["extractionId"]
        .as_str()
        .expect("extraction id")
        .to_string()
}

fn batch_ref(extraction_id: &str) -> Value {
    json!({
        "kind": "extractionBatch",
        "connectionId": CONNECTION,
        "resource": "items",
        "extractionId": extraction_id,
    })
}

fn write_profile(workspace: &Path, connection_id: &str, dsn: &str) {
    let mut file = config::ConnectionsFile::default();
    file.connections.push(Connection {
        connection_id: connection_id.to_string(),
        label: String::from("e2e"),
        kind: ConnectionKind::Sqlite,
        read_only: true,
        endpoint: dsn.to_string(),
        credential_ref: String::new(),
        transport: Default::default(),
    });
    config::save_connections(workspace, &file).expect("connections");
}

/// The workbench path the desktop UI uses: profile → discovery → extraction →
/// visible batch list → bounded preview.
#[tokio::test]
async fn the_workbench_previews_real_extracted_batches() {
    let host = match binary("LEDGER_CONNECTOR_HOST_BIN", "ledger-connector-host") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-connector-host first");
            return;
        }
    };
    std::env::set_var("LEDGER_CONNECTOR_HOST_BIN", &host);
    let worker = match binary("LEDGER_QUERY_BIN", "ledger-query-worker") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-query-worker first");
            return;
        }
    };
    std::env::set_var("LEDGER_QUERY_BIN", &worker);

    let client = StdioConnectorClient::spawn().await.expect("connector host");
    let directory = tempfile::tempdir().expect("workspace");
    let workspace = directory.path();
    let database = workspace.join("source.db");
    seed_database(&database).await;
    // Locks are global per connection; keep this id apart from the tool test.
    let connection = "sqlite-workbench";
    write_profile(workspace, connection, &database.to_string_lossy());

    let credentials = MemoryStore::default();
    let catalog = workbench::discover(workspace, connection, &client, &credentials)
        .await
        .expect("discover");
    assert_eq!(catalog.resources.len(), 1);
    assert_eq!(catalog.resources[0].resource, "items");

    let summary = workbench::extract(workspace, connection, "items", &client, &credentials)
        .await
        .expect("extract");
    assert_eq!(summary.status, ExtractionStatus::Committed);
    assert_eq!(summary.row_count, 3);
    assert_eq!(summary.files, 1);

    let batches =
        dataset::list_extractions(workspace, Some(connection), Some("items"), 50).expect("list");
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].extraction_id, summary.extraction_id);

    let preview = workbench::preview_table(workspace, &summary.table).expect("preview");
    assert_eq!(preview.kind, PreviewKind::Table);
    assert_eq!(preview.headers, vec!["id", "name", "score"]);
    assert_eq!(preview.rows.len(), 3);
    assert!(!preview.truncated);
}

#[tokio::test]
async fn the_data_tools_run_against_the_real_connector_host() {
    let host = match binary("LEDGER_CONNECTOR_HOST_BIN", "ledger-connector-host") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-connector-host first");
            return;
        }
    };
    std::env::set_var("LEDGER_CONNECTOR_HOST_BIN", &host);

    let client = StdioConnectorClient::spawn().await.expect("connector host");
    assert!(client.health().serves(ConnectionKind::Sqlite));

    let directory = tempfile::tempdir().expect("workspace");
    let workspace = directory.path();
    let database = workspace.join("source.db");
    seed_database(&database).await;

    let ctx = context(workspace, &database.to_string_lossy());
    let registry = Registry::with_client(Arc::new(client));

    let discovered = call(
        &registry,
        &ctx,
        "data.discover",
        json!({ "connectionId": CONNECTION }),
        "call-discover",
    )
    .await;
    assert_eq!(
        discovered.status,
        ToolStatus::Succeeded,
        "{:?}",
        discovered.error_message
    );
    let catalog = text_of(&discovered);
    assert_eq!(catalog["resourceCount"], 1);
    assert_eq!(catalog["resources"][0]["resource"], "items");
    assert_eq!(catalog["resources"][0]["primaryKey"][0], "id");
    assert!(dataset::catalog_file(workspace, CONNECTION)
        .expect("catalog path")
        .is_file());

    let first = extract(&registry, &ctx, "call-extract-1").await;
    let second = extract(&registry, &ctx, "call-extract-2").await;
    let first_manifest = manifest(workspace, &first);
    let second_manifest = manifest(workspace, &second);
    assert!(matches!(first_manifest.status, ExtractionStatus::Committed));
    assert_eq!(first_manifest.row_count, 3);
    assert_eq!(first_manifest.primary_key, vec![String::from("id")]);
    assert_eq!(first_manifest.files.len(), 1);
    assert_eq!(first_manifest.files[0].sha256.len(), 64);
    assert_eq!(
        first_manifest.content_hash, second_manifest.content_hash,
        "the same source data must hash the same on a rerun"
    );
    assert!(dataset::cleanup_stale_staging(workspace).is_ok());

    let worker = match binary("LEDGER_QUERY_BIN", "ledger-query-worker") {
        Some(path) => path,
        None => {
            eprintln!("skipping diff: build ledger-query-worker first");
            return;
        }
    };
    std::env::set_var("LEDGER_QUERY_BIN", &worker);

    let diff = call(
        &registry,
        &ctx,
        "data.diff",
        json!({
            "left": batch_ref(&first),
            "right": batch_ref(&second),
            "keyColumns": ["id"],
        }),
        "call-diff",
    )
    .await;
    assert_eq!(
        diff.status,
        ToolStatus::Succeeded,
        "{:?}",
        diff.error_message
    );
    let summary = text_of(&diff);
    assert_eq!(summary["counts"]["added"], 0);
    assert_eq!(summary["counts"]["removed"], 0);
    assert_eq!(summary["counts"]["changed"], 0);
    assert_eq!(summary["counts"]["unchanged"], 3);
    let first_diff = summary["diffId"].as_str().expect("diff id").to_string();
    assert!(workspace
        .join(diff.artifact_path.as_deref().expect("artifact path"))
        .is_file());

    let repeated = call(
        &registry,
        &ctx,
        "data.diff",
        json!({
            "left": batch_ref(&first),
            "right": batch_ref(&second),
            "keyColumns": ["id"],
        }),
        "call-diff-again",
    )
    .await;
    assert_eq!(repeated.status, ToolStatus::Succeeded);
    let second_diff = text_of(&repeated)["diffId"]
        .as_str()
        .expect("diff id")
        .to_string();
    let first_record =
        dataset::read_diff_manifest(&dataset::diff_dir(workspace, &first_diff).expect("diff dir"))
            .expect("first manifest");
    let second_record =
        dataset::read_diff_manifest(&dataset::diff_dir(workspace, &second_diff).expect("diff dir"))
            .expect("second manifest");
    assert!(first_record.output_hash.is_some());
    assert_eq!(
        first_record.output_hash, second_record.output_hash,
        "the same input pair must hash the same on a rerun"
    );
}
