//! End-to-end check of the M4 conversation loop against a local mock of an
//! OpenAI-compatible SSE endpoint. The mock asks for `db.query` on the first
//! turn and answers with text on the second, so the test covers approval,
//! streaming, tool execution, permanent grants and audit files without any
//! network access or GUI.

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ledger_agent::{AgentRuntime, ApprovalGate, EventSink};
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_orchestration::config::{self, ConnectionsFile};
use ledger_orchestration::connector_client::{ConnectorClient, HostHealth};
use ledger_orchestration::credentials::{CredentialStore, MemoryStore};
use ledger_orchestration::error::{data_error, DataError};
use ledger_tools::error::ErrorCode;
use ledger_tools::tools::{self, ToolContext};
use ledger_tools::{policy, session, store, ToolError};
use ledger_types::{
    AgentEvent, AgentEventKind, ApprovalAction, ApprovalDecision, ApprovalRequest, Catalog,
    ChatRole, ColumnSchema, Connection, ConnectionKind, Locale, LogicalType, ModelEndpoint,
    ModelSettings, PolicyAction, ScalarValue, ToolStatus,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Stands in for the connector host: the loop under test cares that `db.query`
/// reaches a host and turns its Parquet result into the CSV artifact, not which
/// database answered.
struct FakeConnector;

#[async_trait]
impl ConnectorClient for FakeConnector {
    fn health(&self) -> HostHealth {
        HostHealth {
            protocol_version: 1,
            connection_kinds: vec![ConnectionKind::Sqlite],
        }
    }

    async fn discover(&self, _connection: &Connection, _auth: &str) -> Result<Catalog, DataError> {
        Err(data_error(ErrorCode::Internal, "not used in this test"))
    }

    async fn extract(&self, _request: &ExtractRequest) -> Result<ExtractResponse, DataError> {
        Err(data_error(ErrorCode::Internal, "not used in this test"))
    }

    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, DataError> {
        let columns = vec![
            ColumnSchema {
                name: String::from("region"),
                logical_type: LogicalType::String,
                nullable: true,
            },
            ColumnSchema {
                name: String::from("amount"),
                logical_type: LogicalType::Int64,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![
                Some(ScalarValue::String(String::from("north"))),
                Some(ScalarValue::Int64(10)),
            ],
            vec![
                Some(ScalarValue::String(String::from("south"))),
                Some(ScalarValue::Int64(20)),
            ],
        ];
        let path = std::path::Path::new(request.output.path());
        let mut sink = ledger_parquet_io::BatchSink::create(path, &columns)?;
        sink.write(&ledger_parquet_io::record_batch(&columns, &rows)?)?;
        let summary = sink.finish()?;
        Ok(QueryResponse::Preview {
            columns,
            row_count: summary.row_count,
            bytes: summary.bytes,
            truncated: false,
            sha256: summary.sha256,
        })
    }

    async fn call_tool(
        &self,
        _request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<ledger_connector_protocol::CallToolResponse, DataError> {
        Err(data_error(ErrorCode::Internal, "not used in this test"))
    }

    async fn write_back(
        &self,
        _request: &ledger_connector_protocol::WriteBackRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, DataError> {
        Err(data_error(ErrorCode::Internal, "not used in this test"))
    }
}

#[derive(Default)]
struct AutoApprove {
    requests: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalGate for AutoApprove {
    async fn decide(
        &self,
        _session_id: &str,
        request: &ApprovalRequest,
    ) -> Result<ApprovalDecision, ToolError> {
        self.requests
            .lock()
            .expect("approval lock")
            .push(request.clone());
        Ok(ApprovalDecision {
            action: ApprovalAction::AllowProject,
            decided_at: store::now(),
        })
    }
}

#[derive(Default)]
struct RecordingEvents {
    events: Mutex<Vec<AgentEvent>>,
}

impl EventSink for RecordingEvents {
    fn emit(&self, event: AgentEvent) {
        self.events.lock().expect("event lock").push(event);
    }
}

#[tokio::test]
async fn conversation_runs_tool_call_and_records_audit() {
    let workspace = tempfile::tempdir().expect("workspace");
    let endpoint = spawn_mock_model().await;

    let dsn = seed_sqlite(workspace.path()).await;
    write_settings(workspace.path(), &endpoint);

    let credentials = Arc::new(MemoryStore::default());
    credentials.set("dsn", &dsn).expect("dsn");
    credentials.set("model-key", "test-key").expect("key");

    let approvals = Arc::new(AutoApprove::default());
    let events = Arc::new(RecordingEvents::default());
    let runtime = AgentRuntime {
        workspace: workspace.path().to_path_buf(),
        global_root: workspace.path().join("global"),
        model_path: config::model_path(workspace.path()),
        credentials,
        approval: approvals.clone(),
        events: events.clone(),
        http: reqwest::Client::new(),
        registry: Arc::new(tools::Registry::with_client(Arc::new(FakeConnector))),
        locks: Default::default(),
        max_steps: 4,
        locale: Locale::Chinese,
    };

    let session = session::create(workspace.path()).expect("session");
    let session_id = session.id.clone();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        runtime.send_turn(&session_id, "按地区统计销售额", &[]),
    )
    .await
    .expect("turn timed out")
    .expect("turn failed");

    assert_eq!(result.title, "按地区统计销售额");

    let tool = result
        .messages
        .iter()
        .find(|message| message.role == ChatRole::Tool)
        .expect("tool message");
    let tool_result = tool.tool_result.as_ref().expect("tool result");
    assert_eq!(tool_result.status, ToolStatus::Succeeded);
    assert_eq!(tool_result.row_count, Some(2));
    assert_eq!(tool_result.columns.len(), 2);

    let artifact = workspace
        .path()
        .join(tool_result.artifact_path.as_ref().expect("artifact path"));
    let csv = std::fs::read_to_string(&artifact).expect("artifact file");
    assert!(csv.contains("region,amount"), "csv header missing: {csv}");
    assert!(csv.contains("north,10"), "csv row missing: {csv}");
    assert!(csv.contains("south,20"), "csv row missing: {csv}");

    let final_message = result
        .messages
        .iter()
        .rev()
        .find(|message| message.role == ChatRole::Assistant && message.tool_calls.is_empty())
        .expect("final assistant message");
    assert!(final_message.content.contains("查询完成"));

    let approved: Vec<_> = approvals
        .requests
        .lock()
        .expect("approval lock")
        .iter()
        .map(|request| request.tool.clone())
        .collect();
    assert_eq!(approved, vec!["model.chat", "db.query"]);

    let project_policy = policy::load(workspace.path()).expect("policy");
    assert_eq!(project_policy.grants.len(), 1);
    assert!(project_policy
        .grants
        .iter()
        .all(|grant| grant.tool == "model.chat"));
    assert_eq!(project_policy.connection_grants.len(), 1);
    let grant = &project_policy.connection_grants[0];
    assert_eq!(grant.connection_id, "local");
    assert_eq!(grant.resource, "*");
    assert_eq!(grant.action, PolicyAction::Read);
    assert!(grant.fingerprint.starts_with("local#"));

    let session_dir = session::dir(workspace.path(), &session_id).expect("session dir");
    let calls = std::fs::read_to_string(session_dir.join("tool-calls.jsonl")).expect("audit");
    let lines: Vec<_> = calls
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 3, "expected two chats and one query: {calls}");
    assert!(lines[2].contains("\"authorization\":\"projectPolicy\""));
    assert!(lines.iter().any(|line| line.contains("db.query")));

    let contexts =
        std::fs::read_to_string(session_dir.join("context.jsonl")).expect("context audit");
    assert_eq!(contexts.lines().filter(|line| !line.is_empty()).count(), 2);

    let kinds: Vec<_> = events
        .events
        .lock()
        .expect("event lock")
        .iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&AgentEventKind::TurnStarted));
    assert!(kinds.contains(&AgentEventKind::Delta));
    assert!(kinds.contains(&AgentEventKind::ToolFinished));
    assert!(kinds.contains(&AgentEventKind::TurnFinished));
}

#[tokio::test]
async fn model_infer_records_context_and_annotates_output() {
    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("notes.txt"), "alpha beta gamma").expect("input");
    let endpoint = spawn_mock_once(final_stream()).await;
    write_settings(workspace.path(), &endpoint);

    let credentials = Arc::new(MemoryStore::default());
    credentials.set("model-key", "test-key").expect("key");
    let session = session::create(workspace.path()).expect("session");
    let context = ToolContext::load(
        workspace.path(),
        &workspace.path().join("global"),
        &config::model_path(workspace.path()),
        &session.id,
        credentials,
        reqwest::Client::new(),
    )
    .expect("tool context");

    let arguments = serde_json::json!({
        "inputPath": "notes.txt",
        "instruction": "总结这份文件",
    })
    .to_string();
    let plan = tools::Registry::builtin()
        .plan("model.infer", &arguments, &context)
        .expect("plan");
    assert!(!plan.prepared().request_hash.is_empty());
    let result = plan.execute(&context, "call-infer").await;
    assert_eq!(result.status, ToolStatus::Succeeded);

    let artifact = workspace
        .path()
        .join(result.artifact_path.as_ref().expect("artifact path"));
    let text = std::fs::read_to_string(&artifact).expect("artifact");
    assert!(text.starts_with("<!-- ledger artifact"), "{text}");
    assert!(text.contains("source: model.infer"));
    assert!(text.contains("model: mock-model"));
    assert!(text.contains("contextHash:"));
    assert!(text.contains("查询完成"));

    let session_dir = session::dir(workspace.path(), &session.id).expect("session dir");
    let contexts =
        std::fs::read_to_string(session_dir.join("context.jsonl")).expect("context audit");
    assert!(
        contexts.contains("\"rulesVersion\":\"context-v1+infer\""),
        "{contexts}"
    );
    assert!(contexts.contains("\"files\":1"), "{contexts}");
    assert!(contexts.contains("L0+L4"), "{contexts}");
    assert!(contexts.contains("\"path\":\"notes.txt\""), "{contexts}");
}

async fn seed_sqlite(workspace: &Path) -> String {
    sqlx::any::install_default_drivers();
    let path = workspace.join("sales.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("sqlite pool");
    sqlx::query("create table sales (region text, amount integer)")
        .execute(&pool)
        .await
        .expect("create table");
    sqlx::query("insert into sales values ('north', 10), ('south', 20)")
        .execute(&pool)
        .await
        .expect("insert rows");
    pool.close().await;

    format!("sqlite://{}?mode=ro", path.display())
}

fn write_settings(workspace: &Path, base_url: &str) {
    config::save_model_file(
        &config::model_path(workspace),
        &ModelSettings {
            endpoint_id: Some(String::from("mock")),
            endpoints: vec![ModelEndpoint {
                id: String::from("mock"),
                label: String::from("Mock"),
                base_url: base_url.to_string(),
                model: String::from("mock-model"),
                credential_ref: String::from("model-key"),
            }],
        },
    )
    .expect("model settings");
    config::save_connections(
        workspace,
        &ConnectionsFile {
            version: 1,
            connections: vec![Connection {
                connection_id: String::from("local"),
                label: String::from("Local SQLite"),
                kind: ConnectionKind::Sqlite,
                endpoint: String::new(),
                credential_ref: String::from("dsn"),
                transport: Default::default(),
            }],
        },
    )
    .expect("connections");
}

/// Serves two chat completions: the first requests `db.query` (wire name
/// `db_query`), the second finishes with text.
async fn spawn_mock_model() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let body = read_request(&mut stream).await;
            let payload = if body.contains("\"role\":\"tool\"") {
                final_stream()
            } else {
                tool_stream()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write response");
            stream.flush().await.expect("flush");
        }
    });
    format!("http://{address}/v1")
}

/// Serves one chat completion with a fixed SSE payload.
async fn spawn_mock_once(payload: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let _ = read_request(&mut stream).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        stream.flush().await.expect("flush");
    });
    format!("http://{address}/v1")
}

fn tool_stream() -> String {
    let arguments =
        "{\"connectionId\":\"local\",\"sql\":\"select region, amount from sales order by region\"}";
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"我来查询。\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_1\",\"function\":{{\"name\":\"db_query\",\"arguments\":{}}}}}]}}}}]}}\n\ndata: [DONE]\n\n",
        serde_json::to_string(arguments).expect("arguments")
    )
}

fn final_stream() -> String {
    String::from(
        "data: {\"choices\":[{\"delta\":{\"content\":\"查询完成，结果已写入工作区。\"}}]}\n\ndata: [DONE]\n\n",
    )
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(index) = find_headers_end(&buffer) {
            let header = String::from_utf8_lossy(&buffer[..index]).to_string();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            let body_start = index + 4;
            while buffer.len() < body_start + length {
                let read = stream.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            return String::from_utf8_lossy(&buffer[body_start..]).to_string();
        }

        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            return String::new();
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}
