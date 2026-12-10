//! End-to-end acceptance for the data pipeline: the control-plane tools drive
//! the real connector host process against a real SQLite database.
//!
//! The companion binaries must already be built next to the test binary
//! (`cargo build --project_dir`), or be pointed at with
//! `LEDGER_CONNECTOR_HOST_BIN` and `LEDGER_TABULAR_ENGINE_BIN`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_agent_tools::tools::{Registry, ToolContext};
use ledger_connector_client::{ConnectorClient, StdioConnectorClient};
use ledger_settings::config;
use ledger_settings::credentials::MemoryStore;
use ledger_types::{
    Connection, ConnectionKind, ExtractionStatus, ModelSettings, PreviewKind, ToolResult,
    ToolStatus,
};
use ledger_workspace::{extraction, store, workbench};
use serde_json::{json, Value};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::Connection as SqlConnection;

const CONNECTION: &str = "sqlite-e2e";

/// Resolves a companion binary from the override variable, next to the test
/// executable, or from the project_dir `target/debug` directory (the test binary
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

fn context(project_dir: &Path, dsn: &str) -> ToolContext {
    let artifact_dir = project_dir
        .join(".ledger")
        .join("sessions")
        .join("e2e")
        .join("artifacts");
    store::ensure_dir(&artifact_dir).expect("artifact dir");
    ToolContext {
        project_dir: project_dir.to_path_buf(),
        global_root: project_dir.join("global"),
        session_id: String::from("e2e"),
        artifact_dir,
        credentials: Arc::new(MemoryStore::default()),
        http: reqwest::Client::new(),
        model_settings: ModelSettings::default(),
        connections: vec![Connection {
            connection_id: CONNECTION.to_string(),
            label: String::from("e2e"),
            kind: ConnectionKind::Sqlite,
            endpoint: dsn.to_string(),
            credential_ref: String::new(),
            transport: Default::default(),
        }],
        current_task: None,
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

fn manifest(project_dir: &Path, extraction_id: &str) -> ledger_types::ExtractionRecord {
    ledger_workspace::extraction::load_blocking(project_dir, extraction_id).expect("record")
}

async fn extract(registry: &Registry, ctx: &ToolContext, call_id: &str) -> String {
    let result = call(
        registry,
        ctx,
        "connection.extract",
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

fn write_profile(project_dir: &Path, connection_id: &str, dsn: &str) {
    config::save_connection(
        project_dir,
        &Connection {
            connection_id: connection_id.to_string(),
            label: String::from("e2e"),
            kind: ConnectionKind::Sqlite,
            endpoint: dsn.to_string(),
            credential_ref: String::new(),
            transport: Default::default(),
        },
    )
    .expect("connections");
}

/// The workbench path the desktop UI uses: profile → discovery → extraction →
/// visible batch list → bounded preview.
#[tokio::test]
async fn the_workbench_previews_real_extracted_batches() {
    let host = match binary("LEDGER_CONNECTOR_HOST_BIN", "ledger-connector-runtime") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-connector-runtime first");
            return;
        }
    };
    std::env::set_var("LEDGER_CONNECTOR_HOST_BIN", &host);
    let worker = match binary("LEDGER_TABULAR_ENGINE_BIN", "ledger-tabular-engine") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-tabular-engine first");
            return;
        }
    };
    std::env::set_var("LEDGER_TABULAR_ENGINE_BIN", &worker);

    let client = StdioConnectorClient::spawn().await.expect("connector host");
    let directory = tempfile::tempdir().expect("project_dir");
    let project_dir = directory.path();
    let database = project_dir.join("source.db");
    seed_database(&database).await;
    // Locks are global per connection; keep this id apart from the tool test.
    let connection = "sqlite-workbench";
    write_profile(project_dir, connection, &database.to_string_lossy());

    let credentials = MemoryStore::default();
    let catalog = workbench::discover(project_dir, connection, &client, &credentials)
        .await
        .expect("discover");
    assert_eq!(catalog.resources.len(), 1);
    assert_eq!(catalog.resources[0].resource, "items");

    let summary = workbench::extract(
        project_dir,
        connection,
        "items",
        None,
        &client,
        &credentials,
    )
    .await
    .expect("extract");
    assert_eq!(summary.status, ExtractionStatus::Committed);
    assert_eq!(summary.row_count, 3);
    assert_eq!(summary.files, 1);

    let batches = extraction::list_extractions(project_dir, Some(connection), Some("items"), 50)
        .await
        .expect("list");
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].extraction_id, summary.extraction_id);

    let preview = workbench::preview_table(project_dir, &summary.table).expect("preview");
    assert_eq!(preview.kind, PreviewKind::Table);
    assert_eq!(preview.headers, vec!["id", "name", "score"]);
    assert_eq!(preview.rows.len(), 3);
    assert!(!preview.truncated);
}

#[tokio::test]
async fn the_data_tools_run_against_the_real_connector_host() {
    let host = match binary("LEDGER_CONNECTOR_HOST_BIN", "ledger-connector-runtime") {
        Some(path) => path,
        None => {
            eprintln!("skipping end-to-end run: build ledger-connector-runtime first");
            return;
        }
    };
    std::env::set_var("LEDGER_CONNECTOR_HOST_BIN", &host);

    let client = StdioConnectorClient::spawn().await.expect("connector host");
    assert!(client.health().serves(ConnectionKind::Sqlite));

    let directory = tempfile::tempdir().expect("project_dir");
    let project_dir = directory.path();
    let database = project_dir.join("source.db");
    seed_database(&database).await;

    write_profile(project_dir, CONNECTION, &database.to_string_lossy());
    let ctx = context(project_dir, &database.to_string_lossy());
    let registry = Registry::with_client(Arc::new(client));

    let discovered = call(
        &registry,
        &ctx,
        "connection.discover",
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
    let stored = ledger_connector_client::read_catalog(project_dir, CONNECTION)
        .expect("read catalog")
        .expect("catalog row");
    assert_eq!(stored.resources.len(), 1);
    assert_eq!(stored.resources[0].resource, "items");

    let first = extract(&registry, &ctx, "call-extract-1").await;
    let second = extract(&registry, &ctx, "call-extract-2").await;
    let first_manifest = manifest(project_dir, &first);
    let second_manifest = manifest(project_dir, &second);
    assert!(matches!(first_manifest.status, ExtractionStatus::Committed));
    assert_eq!(first_manifest.row_count, 3);
    assert_eq!(first_manifest.primary_key, vec![String::from("id")]);
    assert_eq!(first_manifest.files.len(), 1);
    assert_eq!(first_manifest.files[0].sha256.len(), 64);
    assert_eq!(
        first_manifest.rows_hash, second_manifest.rows_hash,
        "the same source data must hash the same on a rerun"
    );
    assert!(ledger_parquet_catalog::cleanup_stale_staging(project_dir).is_ok());

    let worker = match binary("LEDGER_TABULAR_ENGINE_BIN", "ledger-tabular-engine") {
        Some(path) => path,
        None => {
            eprintln!("skipping diff: build ledger-tabular-engine first");
            return;
        }
    };
    std::env::set_var("LEDGER_TABULAR_ENGINE_BIN", &worker);

    let diff = call(
        &registry,
        &ctx,
        "dataset.diff",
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
    assert!(project_dir
        .join(diff.artifact_path.as_deref().expect("artifact path"))
        .is_file());

    let repeated = call(
        &registry,
        &ctx,
        "dataset.diff",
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
    // ADR-029: read diff records from ledger.db.
    let diffs = ledger_parquet_catalog::list_diffs(project_dir, 10).expect("list diffs");
    let first_record = diffs
        .iter()
        .find(|d| d.diff_id == first_diff)
        .expect("first diff");
    let second_record = diffs
        .iter()
        .find(|d| d.diff_id == second_diff)
        .expect("second diff");
    assert!(first_record.output_hash.is_some());
    assert_eq!(
        first_record.output_hash, second_record.output_hash,
        "the same input pair must hash the same on a rerun"
    );
}
