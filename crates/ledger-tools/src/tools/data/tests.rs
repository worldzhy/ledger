use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ledger_core::{
    Catalog, ColumnSchema, ConnectionKind, DiffStatus, LogicalType, ModelSettings, Resource,
    ResourceKind, ScalarValue, ToolResult, ToolStatus, WriteMode,
};

use super::*;
use crate::config;
use crate::connector_client::HostHealth;
use crate::credentials::{CredentialStore, MemoryStore};
use crate::tools::Registry;
use ledger_batch::{record_batch, BatchSink};
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_data::error::{data_error, DataError};

/// Locks are global per (connection, resource); keep this id distinct from
/// the extraction tests so parallel runs cannot collide.
const CONNECTION: &str = "fake-tools01";

fn schema() -> Vec<ColumnSchema> {
    vec![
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
    ]
}

fn row(id: i64, name: &str) -> Vec<Option<ScalarValue>> {
    vec![
        Some(ScalarValue::Int64(id)),
        Some(ScalarValue::String(name.to_string())),
    ]
}

/// Serves one fixed batch per `extract`, ignoring cursors.
struct FakeConnector {
    batches: Vec<Vec<Vec<Option<ScalarValue>>>>,
    reads: AtomicUsize,
}

#[async_trait]
impl ConnectorClient for FakeConnector {
    fn health(&self) -> HostHealth {
        HostHealth {
            protocol_version: ledger_connector_protocol::PROTOCOL_VERSION,
            connection_kinds: vec![ConnectionKind::Sqlite],
        }
    }

    async fn discover(&self, connection: &Connection, _auth: &str) -> Result<Catalog, DataError> {
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources: vec![Resource {
                resource: String::from("orders"),
                kind: ResourceKind::Table,
                write_mode: WriteMode::Replace,
                schema: Some(schema()),
                primary_key: vec![String::from("id")],
            }],
            discovered_at: store::now(),
            fingerprint: String::from("fake-fingerprint"),
        })
    }

    async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, DataError> {
        let index = self
            .reads
            .fetch_add(1, Ordering::SeqCst)
            .min(self.batches.len() - 1);
        let staging = std::path::Path::new(&request.staging_dir);
        let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
        let batch = record_batch(&schema(), &self.batches[index])?;
        let mut sink = BatchSink::create(&path, &schema())?;
        sink.write(&batch)?;
        let summary = sink.finish()?;
        Ok(ExtractResponse {
            files: vec![ledger_core::BatchFile {
                path: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                sha256: summary.sha256,
                row_count: summary.row_count,
            }],
            row_count: summary.row_count,
            bytes: summary.bytes,
            schema_hash: ledger_core::schema_hash(&schema())
                .map_err(|error| data_error(ErrorCode::SchemaMismatch, error.to_string()))?,
            cursor_after: Some(json!({ "offset": index + 1 })),
        })
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, DataError> {
        Err(data_error(
            ErrorCode::Internal,
            "fake connector does not query",
        ))
    }

    async fn call_tool(
        &self,
        _request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<ledger_connector_protocol::CallToolResponse, DataError> {
        Err(data_error(
            ErrorCode::Internal,
            "fake connector does not call tools",
        ))
    }

    async fn write_back(
        &self,
        _request: &ledger_connector_protocol::WriteBackRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, DataError> {
        Err(data_error(
            ErrorCode::Internal,
            "fake connector does not write back",
        ))
    }
}

fn fake() -> Arc<dyn ConnectorClient> {
    Arc::new(FakeConnector {
        batches: vec![
            vec![row(1, "a"), row(2, "b")],
            vec![row(2, "b2"), row(3, "c")],
        ],
        reads: AtomicUsize::new(0),
    })
}

fn profile() -> Connection {
    Connection {
        connection_id: CONNECTION.to_string(),
        label: String::from("fake"),
        kind: ConnectionKind::Sqlite,
        endpoint: String::from("memory"),
        credential_ref: String::new(),
        transport: Default::default(),
    }
}

fn context(workspace: &Path) -> ToolContext {
    let artifact_dir = workspace
        .join(".ledger")
        .join("sessions")
        .join("test")
        .join("artifacts");
    store::ensure_dir(&artifact_dir).expect("artifacts");
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryStore::default());
    ToolContext {
        workspace: workspace.to_path_buf(),
        global_root: workspace.join("global"),
        session_id: String::from("test-session"),
        artifact_dir,
        credentials,
        http: reqwest::Client::new(),
        model_settings: ModelSettings::default(),
        connections: vec![profile()],
    }
}

async fn call(
    registry: &Registry,
    ctx: &ToolContext,
    tool: &str,
    args: Value,
    id: &str,
) -> ToolResult {
    let plan = registry
        .plan(tool, &args.to_string(), ctx)
        .unwrap_or_else(|error| panic!("{tool} plan failed: {error}"));
    plan.execute(ctx, id).await
}

fn text_of(result: &ToolResult) -> Value {
    serde_json::from_str(result.text.as_deref().expect("text")).expect("json text")
}

async fn extract(registry: &Registry, ctx: &ToolContext, id: &str) -> String {
    let result = call(
        registry,
        ctx,
        "data.extract",
        json!({ "connectionId": CONNECTION, "resource": "orders" }),
        id,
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
        "resource": "orders",
        "extractionId": extraction_id,
    })
}

/// The test binary lives under `target/debug/build/...`, so the worker is
/// not adjacent to it; point the control plane at the built binary.
fn prepare_worker() -> bool {
    if std::env::var_os("LEDGER_QUERY_BIN").is_some() {
        return true;
    }
    let name = format!("ledger-query-worker{}", std::env::consts::EXE_SUFFIX);
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name);
    if !candidate.is_file() {
        return false;
    }
    std::env::set_var("LEDGER_QUERY_BIN", &candidate);
    true
}

#[test]
fn dataset_tools_are_always_registered() {
    let builtin = Registry::builtin();
    for name in ["data.discover", "data.extract", "data.diff"] {
        assert!(builtin.get(name).is_some(), "{name} missing");
    }
}

#[test]
fn discover_without_a_connector_is_rejected() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let ctx = context(workspace);
    let registry = Registry::builtin();
    let error = registry
        .plan(
            "data.discover",
            &json!({ "connectionId": CONNECTION }).to_string(),
            &ctx,
        )
        .err()
        .expect("no connector");
    assert_eq!(error.error_code(), ErrorCode::ConnectorUnavailable);
}

/// A missing catalog must read the same to a manual click and to an agent
/// call; both go through the shared data-plane resolver.
#[tokio::test]
async fn manual_and_agent_share_the_missing_catalog_error() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let ctx = context(workspace);
    let mut file = config::ConnectionsFile::default();
    file.connections.push(profile());
    config::save_connections(workspace, &file).expect("connections");
    let client = fake();

    let manual = crate::workbench::extract(
        workspace,
        CONNECTION,
        "orders",
        client.as_ref(),
        &MemoryStore::default(),
    )
    .await
    .expect_err("manual extract without a catalog");
    let agent = Registry::with_client(client)
        .plan(
            "data.extract",
            &json!({ "connectionId": CONNECTION, "resource": "orders" }).to_string(),
            &ctx,
        )
        .err()
        .expect("agent plan without a catalog");

    assert_eq!(manual.error_code(), ErrorCode::ResourceNotFound);
    assert_eq!(manual.error_code(), agent.error_code());
    assert_eq!(manual.to_string(), agent.to_string());
}

#[test]
fn table_refs_serialize_with_camel_case_fields() {
    let value = serde_json::to_value(TableRef::ExtractionBatch {
        connection_id: String::from("c"),
        resource: String::from("r"),
        extraction_id: String::from("e"),
    })
    .expect("table ref");
    assert_eq!(value["kind"], "extractionBatch");
    assert_eq!(value["connectionId"], "c");
    assert!(value.get("connection_id").is_none());

    let initiator = serde_json::to_value(Initiator::Agent {
        session_id: String::from("s"),
        tool_call_id: String::from("t"),
    })
    .expect("initiator");
    assert_eq!(initiator["sessionId"], "s");
    assert_eq!(initiator["toolCallId"], "t");
}

#[tokio::test]
async fn discover_extract_and_diff_run_through_the_tools() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let ctx = context(workspace);
    let registry = Registry::with_client(fake());

    let discovered = call(
        &registry,
        &ctx,
        "data.discover",
        json!({ "connectionId": CONNECTION }),
        "call-discover",
    )
    .await;
    assert_eq!(discovered.status, ToolStatus::Succeeded);
    let catalog = text_of(&discovered);
    assert_eq!(catalog["catalogFingerprint"], "fake-fingerprint");
    assert_eq!(catalog["resourceCount"], 1);
    assert_eq!(catalog["resources"][0]["primaryKey"][0], "id");

    let left = extract(&registry, &ctx, "call-extract-1").await;
    let right = extract(&registry, &ctx, "call-extract-2").await;

    let retried = call(
        &registry,
        &ctx,
        "data.extract",
        json!({
            "connectionId": CONNECTION,
            "resource": "orders",
            "retryOf": { "kind": "extraction", "id": left },
        }),
        "call-extract-retry",
    )
    .await;
    assert_eq!(retried.status, ToolStatus::Succeeded);
    let retried_id = text_of(&retried)["extractionId"]
        .as_str()
        .expect("retried id")
        .to_string();
    let retried_record = dataset::read_extraction_manifest(
        &dataset::extraction_dir(workspace, CONNECTION, "orders", &retried_id)
            .expect("retried dir"),
    )
    .expect("retried manifest");
    assert_eq!(
        retried_record.retry_of,
        Some(RecordRef {
            kind: RecordKind::Extraction,
            id: left.clone(),
        })
    );

    // A wrong key set fails before the worker starts and still leaves a
    // DiffRecord carrying the diff id.
    let failed = call(
        &registry,
        &ctx,
        "data.diff",
        json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["name"] }),
        "call-diff-bad",
    )
    .await;
    assert_eq!(failed.status, ToolStatus::Failed);
    assert_eq!(failed.error_code, Some(ErrorCode::KeyMismatch));
    let diff_id = text_of(&failed)["diffId"]
        .as_str()
        .expect("diff id")
        .to_string();
    let record =
        dataset::read_diff_manifest(&dataset::diff_dir(workspace, &diff_id).expect("diff dir"))
            .expect("manifest");
    assert_eq!(record.status, DiffStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::KeyMismatch));

    if !prepare_worker() {
        eprintln!("skipping worker diff: build ledger-query-worker or set LEDGER_QUERY_BIN");
        return;
    }

    let diff = call(
        &registry,
        &ctx,
        "data.diff",
        json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["id"] }),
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
    assert_eq!(summary["counts"]["added"], 1);
    assert_eq!(summary["counts"]["removed"], 1);
    assert_eq!(summary["counts"]["changed"], 1);
    assert_eq!(summary["counts"]["unchanged"], 0);
    assert_eq!(diff.row_count, Some(4));

    let artifact = workspace.join(diff.artifact_path.as_deref().expect("artifact path"));
    assert!(artifact.is_file());
    assert!(diff
        .content_hash
        .as_deref()
        .is_some_and(|hash| hash.len() == 64));

    let succeeded_id = summary["diffId"].as_str().expect("diff id").to_string();
    let retried = call(
        &registry,
        &ctx,
        "data.diff",
        json!({
            "left": batch_ref(&left),
            "right": batch_ref(&right),
            "keyColumns": ["id"],
            "retryOf": { "kind": "diff", "id": succeeded_id },
        }),
        "call-diff-retry",
    )
    .await;
    assert_eq!(retried.status, ToolStatus::Succeeded);
    let retried_id = text_of(&retried)["diffId"]
        .as_str()
        .expect("retried diff id")
        .to_string();
    let retried_record =
        dataset::read_diff_manifest(&dataset::diff_dir(workspace, &retried_id).expect("dir"))
            .expect("retried manifest");
    assert_eq!(
        retried_record.retry_of,
        Some(RecordRef {
            kind: RecordKind::Diff,
            id: succeeded_id.clone(),
        })
    );
}

#[test]
fn a_local_diff_is_never_granted_permanently() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let sha = "0".repeat(64);
    let input: DiffInput = parse_args(&json!({
        "left": { "kind": "workspaceFile", "path": "a.csv", "sha256": sha },
        "right": { "kind": "workspaceFile", "path": "b.csv", "sha256": sha },
    }))
    .expect("args");
    let prepared = input.prepare(&ctx).expect("prepare");
    assert_eq!(prepared.tool, "data.diff");
    assert!(!prepared.permanent_allowed);
    assert!(prepared.policy.is_none());
}

#[test]
fn retry_targets_must_exist() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let missing = RecordRef {
        kind: RecordKind::Extraction,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&missing))
        .expect_err("missing batch");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);

    let missing = RecordRef {
        kind: RecordKind::Diff,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_diff_retry(&ctx, Some(&missing)).expect_err("missing diff");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);

    let wrong_kind = RecordRef {
        kind: RecordKind::Diff,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&wrong_kind))
        .expect_err("wrong kind");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
}

#[test]
fn changing_an_endpoint_invalidates_the_existing_grant() {
    use crate::policy::{grant_connection, is_connection_granted, ConnectionKey};
    use ledger_core::{PolicyAction, ProjectPolicy, ANY_RESOURCE};

    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    ctx.credentials
        .set("http-cred", "")
        .expect("store credential");
    let mut connection = Connection {
        connection_id: String::from("http-grant01"),
        kind: ConnectionKind::Http,
        label: String::from("grant"),
        endpoint: String::from("https://example.com/a"),
        credential_ref: String::from("http-cred"),
        transport: Default::default(),
    };

    let before = destination(&connection, "");
    let mut policy = ProjectPolicy::default();
    let key = ConnectionKey {
        connection_id: connection.connection_id.clone(),
        resource: String::from(ANY_RESOURCE),
        action: PolicyAction::Read,
        fingerprint: before.clone(),
    };
    assert!(grant_connection(&mut policy, &key));
    assert!(is_connection_granted(&policy, &key));

    connection.endpoint = String::from("https://example.com/b");
    let after = destination(&connection, "");
    assert_ne!(before, after);
    assert!(!is_connection_granted(
        &policy,
        &ConnectionKey {
            fingerprint: after,
            ..key
        }
    ));
}
