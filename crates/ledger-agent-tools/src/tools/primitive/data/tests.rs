use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{
    Catalog, ColumnSchema, ConnectionKind, LogicalType, ModelSettings, Resource, ResourceKind,
    ScalarValue, ToolResult, ToolStatus, WriteMode,
};

use super::*;
use crate::tools::Registry;
use ledger_connector_client::{ConnectorClientError, HostHealth};
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_parquet_io::{record_batch, BatchSink};
use ledger_workspace::config;
use ledger_workspace::credentials::{CredentialStore, MemoryStore};
use ledger_workspace::error::ErrorCode;

pub(crate) fn coded(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
    ConnectorClientError::Coded {
        code,
        message: message.into(),
    }
}

/// Locks are global per (connection, resource); keep this id distinct from
/// the extraction tests so parallel runs cannot collide.
pub(crate) const CONNECTION: &str = "fake-tools01";

pub(crate) fn schema() -> Vec<ColumnSchema> {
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

pub(crate) fn row(id: i64, name: &str) -> Vec<Option<ScalarValue>> {
    vec![
        Some(ScalarValue::Int64(id)),
        Some(ScalarValue::String(name.to_string())),
    ]
}

/// Serves one fixed batch per `extract`, ignoring watermarks.
pub(crate) struct FakeConnector {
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

    async fn deliver(
        &self,
        _request: &ledger_connector_protocol::DeliverRequest,
    ) -> Result<ledger_connector_protocol::DeliverResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not write back",
        ))
    }
}

pub(crate) fn fake() -> Arc<dyn ConnectorClient> {
    Arc::new(FakeConnector {
        batches: vec![
            vec![row(1, "a"), row(2, "b")],
            vec![row(2, "b2"), row(3, "c")],
        ],
        reads: AtomicUsize::new(0),
    })
}

pub(crate) fn profile() -> Connection {
    Connection {
        connection_id: CONNECTION.to_string(),
        label: String::from("fake"),
        kind: ConnectionKind::Sqlite,
        endpoint: String::from("memory"),
        credential_ref: String::new(),
        transport: Default::default(),
    }
}

pub(crate) fn context(project_dir: &Path) -> ToolContext {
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

pub(crate) async fn call(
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
/// otherwise `Ok(ToolResult)`. Used by deliver guards that fire during
/// planning (source-schema / target-schema validation happen in `prepare`).
pub(crate) async fn call_or_plan_error(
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

pub(crate) fn text_of(result: &ToolResult) -> Value {
    serde_json::from_str(result.text.as_deref().expect("text")).expect("json text")
}

pub(crate) async fn extract(registry: &Registry, ctx: &ToolContext, id: &str) -> String {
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

pub(crate) fn batch_ref(extraction_id: &str) -> Value {
    json!({
        "kind": "extractionBatch",
        "connectionId": CONNECTION,
        "resource": "orders",
        "extractionId": extraction_id,
    })
}

/// The test binary lives under `target/debug/build/...`, so the worker is
/// not adjacent to it; point the control plane at the built binary.
pub(crate) fn prepare_worker() -> bool {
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
        None,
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
    let value = serde_json::to_value(DataSetRef::ExtractionBatch {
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
