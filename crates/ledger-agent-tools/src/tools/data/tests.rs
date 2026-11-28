use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{
    Catalog, ColumnSchema, ConnectionKind, DiffStatus, LogicalType, ModelSettings, Resource,
    ResourceKind, ScalarValue, ToolResult, ToolStatus, WriteMode,
};

use super::*;
use crate::tools::Registry;
use ledger_connector_client::{ConnectorClientError, HostHealth};
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_parquet_io::{record_batch, BatchSink};
use ledger_workspace::config;
use ledger_workspace::credentials::{CredentialStore, MemoryStore};
use ledger_workspace::error::{data_error, DataError, ErrorCode};

fn coded(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
    ConnectorClientError::Coded {
        code,
        message: message.into(),
    }
}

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

/// Serves one fixed batch per `extract`, ignoring watermarks.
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

    async fn discover(
        &self,
        connection: &Connection,
        _auth: &str,
    ) -> Result<Catalog, ConnectorClientError> {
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

    async fn extract(
        &self,
        request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError> {
        let index = self
            .reads
            .fetch_add(1, Ordering::SeqCst)
            .min(self.batches.len() - 1);
        let staging = std::path::Path::new(&request.staging_dir);
        let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
        let batch = record_batch(&schema(), &self.batches[index])
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let mut sink = BatchSink::create(&path, &schema())
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        sink.write(&batch)
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let summary = sink
            .finish()
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        Ok(ExtractResponse {
            files: vec![ledger_types::BatchFile {
                path: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                sha256: summary.sha256,
                row_count: summary.row_count,
            }],
            row_count: summary.row_count,
            bytes: summary.bytes,
            schema_hash: ledger_types::schema_hash(&schema())
                .map_err(|error| coded(ErrorCode::SchemaMismatch, error.to_string()))?,
            watermark_after: Some(json!({ "offset": index + 1 })),
        })
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
        Err(coded(ErrorCode::Internal, "fake connector does not query"))
    }

    async fn call_tool(
        &self,
        _request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<ledger_connector_protocol::CallToolResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not call tools",
        ))
    }

    async fn write_back(
        &self,
        _request: &ledger_connector_protocol::WriteBackRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not write back",
        ))
    }

    async fn restore(
        &self,
        _request: &ledger_connector_protocol::RestoreRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not restore",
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

fn context(project_dir: &Path) -> ToolContext {
    let artifact_dir = project_dir
        .join(".ledger")
        .join("sessions")
        .join("test")
        .join("artifacts");
    store::ensure_dir(&artifact_dir).expect("artifacts");
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryStore::default());
    ToolContext {
        project_dir: project_dir.to_path_buf(),
        global_root: project_dir.join("global"),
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

/// Drives `registry.plan(...).execute(...)` but tolerates a plan-time
/// rejection: returns `Err(ToolError)` when `prepare()` refuses the input,
/// otherwise `Ok(ToolResult)`. Used by write-back guards that fire during
/// planning (source-schema / target-schema validation happen in `prepare`).
async fn call_or_plan_error(
    registry: &Registry,
    ctx: &ToolContext,
    tool: &str,
    args: Value,
    id: &str,
) -> Result<ToolResult, crate::error::ToolError> {
    match registry.plan(tool, &args.to_string(), ctx) {
        Ok(plan) => Ok(plan.execute(ctx, id).await),
        Err(error) => Err(error),
    }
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
    let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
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
    let project_dir = directory.path();
    let ctx = context(project_dir);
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
    let project_dir = directory.path();
    let ctx = context(project_dir);
    let mut file = config::ConnectionsFile::default();
    file.connections.push(profile());
    config::save_connections(project_dir, &file).expect("connections");
    let client = fake();

    let manual = ledger_workspace::workbench::extract(
        project_dir,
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
    let project_dir = directory.path();
    let ctx = context(project_dir);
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
        &dataset::extraction_dir(project_dir, CONNECTION, "orders", &retried_id)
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
        dataset::read_diff_manifest(&dataset::diff_dir(project_dir, &diff_id).expect("diff dir"))
            .expect("manifest");
    assert_eq!(record.status, DiffStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::KeyMismatch));

    if !prepare_worker() {
        eprintln!("skipping worker diff: build ledger-tabular-engine or set LEDGER_QUERY_BIN");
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

    let artifact = project_dir.join(diff.artifact_path.as_deref().expect("artifact path"));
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
        dataset::read_diff_manifest(&dataset::diff_dir(project_dir, &retried_id).expect("dir"))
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
        "left": { "kind": "projectFile", "path": "a.csv", "sha256": sha },
        "right": { "kind": "projectFile", "path": "b.csv", "sha256": sha },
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
    use ledger_types::{PolicyAction, ProjectPolicy, ANY_RESOURCE};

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

// --- TR-1.1: `data.write_back` fail-closed entry branches -----------------
//
// The tool must reject malformed inputs before it ever touches the connector
// host. These tests pin the three entry guards so a future refactor cannot
// silently widen the accepted input set.

/// A non-extractionBatch source (projectFile / queryResult) is rejected
/// before any connector call. The rejection happens at different layers per
/// pass — pinning both so a refactor cannot silently reorder them:
///
/// * `dryRun` builds the plan inside `prepare()`, so `source_schema()`
///   rejects the wrong source kind **at plan time** (agent never sees a
///   `ToolResult`).
/// * `execute` reads the frozen pending snapshot; its `prepare()` does not
///   rebuild the plan, so the wrong source kind is rejected **at execute
///   time** and surfaces as `ToolStatus::Failed` with `InvalidRequest`.
#[tokio::test]
async fn write_back_rejects_non_extraction_batch_source() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let registry = Registry::with_client(fake());

    let source = json!({ "kind": "projectFile", "path": "outputs/result.parquet", "sha256": "0".repeat(64) });
    let base = json!({
        "source": source,
        "connectionId": CONNECTION,
        "targetTable": "orders",
    });

    // dryRun: rejected at plan time.
    let mut dry_run_args = base.clone();
    dry_run_args["mode"] = json!("dryRun");
    let dry_run = call_or_plan_error(
        &registry,
        &ctx,
        "data.write_back",
        dry_run_args,
        "call-wb-source-dryrun",
    )
    .await;
    let error = dry_run.expect_err("dryRun must refuse non-extractionBatch at plan time");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);

    // execute: rejected at execute time.
    let mut execute_args = base.clone();
    execute_args["mode"] = json!("execute");
    let execute = call_or_plan_error(
        &registry,
        &ctx,
        "data.write_back",
        execute_args,
        "call-wb-source-execute",
    )
    .await
    .unwrap_or_else(|error| {
        panic!("execute prepare must succeed for structurally valid input: {error}")
    });
    assert_eq!(execute.status, ToolStatus::Failed);
    assert_eq!(execute.error_code, Some(ErrorCode::InvalidRequest));
}

/// An extractionBatch source without a manifest must fail with
/// ResourceNotFound before any connector call is made. We deliberately point
/// at an extractionId that was never extracted.
#[tokio::test]
async fn write_back_rejects_extraction_batch_without_manifest() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    // Persist the connection so `access::resolve` can find it; we only need
    // the source-schema guard to fire.
    let mut file = config::ConnectionsFile::default();
    file.connections.push(profile());
    config::save_connections(ctx.project_dir.as_path(), &file).expect("connections");

    let registry = Registry::with_client(fake());
    let outcome = call_or_plan_error(
        &registry,
        &ctx,
        "data.write_back",
        json!({
            "source": {
                "kind": "extractionBatch",
                "connectionId": CONNECTION,
                "resource": "orders",
                "extractionId": "never-extracted",
            },
            "connectionId": CONNECTION,
            "targetTable": "orders",
            "mode": "dryRun",
        }),
        "call-wb-no-manifest",
    )
    .await;
    let error = outcome.expect_err("missing manifest must be rejected");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);
}

/// A target table whose catalog entry declares no schema must be rejected
/// with InvalidRequest: the approval card's constrained dropdown needs real
/// columns, and building a draft plan against `schema: None` would silently
/// produce an empty column map.
#[tokio::test]
async fn write_back_rejects_target_table_without_schema() {
    // Use a connection id that does not collide with `CONNECTION` —
    // `data.discover` holds a global lock per connection id, and running
    // this test alongside `discover_extract_and_diff_run_through_the_tools`
    // on the same id would make one of them fail with "another discover is
    // running for this connection".
    const WB_CONNECTION: &str = "fake-wb-no-schema";

    let directory = tempfile::tempdir().expect("temp");
    let mut ctx = context(directory.path());
    // Swap in a unique connection id so the per-connection discover lock
    // does not collide with `discover_extract_and_diff_run_through_the_tools`
    // which also uses `CONNECTION`.
    ctx.connections = vec![Connection {
        connection_id: String::from(WB_CONNECTION),
        ..profile()
    }];
    let registry = Registry::with_client(fake());

    // Discover first so catalog.json lands on disk; then extract to obtain a
    // fully-formed source manifest. `context()` already injects the
    // connection record, so no save_connections is needed.
    let discovered = call(
        &registry,
        &ctx,
        "data.discover",
        json!({ "connectionId": WB_CONNECTION }),
        "call-wb-discover",
    )
    .await;
    assert_eq!(
        discovered.status,
        ToolStatus::Succeeded,
        "discover must succeed before extract: {:?}",
        discovered.error_message
    );
    // Drive extract directly instead of the shared `extract()` helper, which
    // hardcodes `CONNECTION`.
    let extracted = call(
        &registry,
        &ctx,
        "data.extract",
        json!({ "connectionId": WB_CONNECTION, "resource": "orders" }),
        "call-wb-extract-no-schema",
    )
    .await;
    assert_eq!(
        extracted.status,
        ToolStatus::Succeeded,
        "extract must succeed: {:?}",
        extracted.error_message
    );
    let extraction_id = text_of(&extracted)["extractionId"]
        .as_str()
        .expect("extraction id")
        .to_string();

    // Overwrite the catalog on disk with a schema-less entry for `orders`.
    // catalog_resource() reads from this file, not from a live connector
    // call.
    let catalog_path = ctx
        .project_dir
        .join(".ledger")
        .join("connections")
        .join(WB_CONNECTION)
        .join("catalog.json");
    std::fs::write(
        &catalog_path,
        serde_json::to_vec_pretty(&serde_json::json!({
            "connectionId": WB_CONNECTION,
            "resources": [{
                "resource": "orders",
                "kind": "table",
                "writeMode": "replace",
                "primaryKey": [],
                "schema": null,
            }],
            "discoveredAt": "2026-01-01T00:00:00Z",
            "fingerprint": "no-schema-fp",
        }))
        .expect("catalog json"),
    )
    .expect("catalog file");

    let outcome = call_or_plan_error(
        &registry,
        &ctx,
        "data.write_back",
        json!({
            "source": {
                "kind": "extractionBatch",
                "connectionId": WB_CONNECTION,
                "resource": "orders",
                "extractionId": extraction_id,
            },
            "connectionId": WB_CONNECTION,
            "targetTable": "orders",
            "mode": "dryRun",
        }),
        "call-wb-no-target-schema",
    )
    .await;
    let error = outcome.expect_err("schema-less target must be rejected");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
    assert!(
        error.to_string().contains("declares no schema"),
        "unexpected message: {error}"
    );
}
