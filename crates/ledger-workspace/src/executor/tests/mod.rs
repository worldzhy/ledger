use super::*;
use crate::transform_runner::{
    TransformRunError, TransformRunOutcome, TransformRunRequest, TransformRunner,
};
use ledger_db::TaskRunRow;
use ledger_types::{ConnectorSource, DatasetRef, ExtractNodeConfig, GraphNode, OutputPort};
use std::path::Path;

mod extract;
mod preview;
mod review;
mod topology;
mod transform;

/// In-process stand-in for the container runner so executor orchestration
/// tests stay green without Docker. Sandbox correctness is covered by the
/// contract tests and the container contract tests.
pub(super) struct MockTransformRunner;

#[::async_trait::async_trait]
impl TransformRunner for MockTransformRunner {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        run_in_process_transform(&request)
    }
}

/// Shared in-process execution backing the test runners: reads the manifest
/// and translated code the executor wrote into the work dir, reverse-translates
/// the container paths back to host paths, and runs the agent code in-process
/// as the old executor did.
pub(super) fn run_in_process_transform(
    request: &TransformRunRequest,
) -> Result<TransformRunOutcome, TransformRunError> {
    const CONTAINER_OUTPUT: &str = "/work/output.parquet";

    let manifest_bytes = std::fs::read(request.work_dir.join("manifest.json"))
        .map_err(|e| TransformRunError::new(format!("read manifest: {e}")))?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| TransformRunError::new(format!("parse manifest: {e}")))?;
    let kind = manifest["kind"].as_str().unwrap_or("");

    let output_host = request.output_path.to_string_lossy().into_owned();
    let reverse = |code: &str| -> String {
        let mut out = code.to_string();
        if let Some(container_inputs) = manifest["inputs"].as_array() {
            for (container, host) in container_inputs.iter().zip(&request.input_paths) {
                if let Some(container) = container.as_str() {
                    out = out.replace(container, &host.to_string_lossy().into_owned());
                }
            }
        }
        out = out.replace(CONTAINER_OUTPUT, &output_host);
        out
    };

    let input = request
        .input_paths
        .first()
        .cloned()
        .ok_or_else(|| TransformRunError::new("transform has no declared input".to_string()))?;

    match kind {
        "sql" => {
            let translated = std::fs::read_to_string(request.work_dir.join("query.sql"))
                .map_err(|e| TransformRunError::new(format!("read query.sql: {e}")))?;
            let code = reverse(&translated);
            let inputs = request
                .input_paths
                .iter()
                .map(std::path::PathBuf::as_path)
                .collect::<Vec<_>>();
            ledger_tabular_engine::sql::run_executor_sql(&code, &inputs, &request.output_path)
                .map_err(|e| {
                    TransformRunError::new(format!(
                        "sql failed: code={} message={}",
                        e.code, e.message
                    ))
                })?;
        }
        "python" => {
            let translated = std::fs::read_to_string(request.work_dir.join("script.py"))
                .map_err(|e| TransformRunError::new(format!("read script.py: {e}")))?;
            let code = reverse(&translated);
            run_python_mock(&code, &input, &request.output_path)?;
        }
        other => {
            return Err(TransformRunError::new(format!(
                "unknown manifest kind: {other}"
            )))
        }
    }

    Ok(TransformRunOutcome {
        exit_code: Some(0),
        timed_out: false,
        stderr_tail: String::new(),
    })
}

fn run_python_mock(
    script: &str,
    input: &std::path::Path,
    output: &std::path::Path,
) -> Result<(), TransformRunError> {
    use std::process::Command;
    let out = Command::new("python3")
        .arg("-c")
        .arg(script)
        .env("LEDGER_INPUT_PATH", input)
        .env("LEDGER_OUTPUT_PATH", output)
        .env(
            "LEDGER_EVIDENCE_PATH",
            output.with_file_name("evidence.parquet"),
        )
        .output()
        .map_err(|e| TransformRunError::new(format!("spawn python3: {e}")))?;
    if !out.status.success() {
        return Err(TransformRunError::new(format!(
            "python failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(())
}

/// Connector stub: every deliver dry-run reports 42 rows and every execute
/// writes 42, so the second gate is exercised without a real host.
pub(super) struct DeliverStub;

#[async_trait::async_trait]
impl ConnectorClient for DeliverStub {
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

pub(super) fn stub_error() -> ledger_connector_client::ConnectorClientError {
    ledger_connector_client::ConnectorClientError::Coded {
        code: ledger_error_codes::ErrorCode::Internal,
        message: String::from("stub"),
    }
}

pub(super) use ledger_types::sha256_hex;

pub(super) fn register_script(project_dir: &Path, source: &str) -> String {
    register_script_in_language(
        project_dir,
        "test-transform",
        source,
        ledger_types::ScriptLanguage::Python,
    )
}

pub(super) fn sql_spec(
    project_dir: &Path,
    source: impl Into<String>,
) -> ledger_types::TransformSpec {
    sql_spec_named(project_dir, "test-transform", source)
}

pub(super) fn sql_spec_named(
    project_dir: &Path,
    name: &str,
    source: impl Into<String>,
) -> ledger_types::TransformSpec {
    let source = source.into();
    ledger_types::TransformSpec::Script {
        script_id: register_script_in_language(
            project_dir,
            name,
            &source,
            ledger_types::ScriptLanguage::Sql,
        ),
    }
}

fn register_script_in_language(
    project_dir: &Path,
    name: &str,
    source: &str,
    language: ledger_types::ScriptLanguage,
) -> String {
    let project = project_dir.to_path_buf();
    let name = name.to_string();
    let source = source.to_string();
    ledger_db::run_sync(&project, {
        let project = project.clone();
        move |pool| {
            Box::pin(async move {
                let store = ledger_db::ContentStore::new(&project, pool).await?;
                let script_id = ledger_types::sha256_hex(source.as_bytes());
                store
                    .put_transform_script(&script_id, &name, language, &source, "test")
                    .await
                    .map(|script| script.script_id)
            })
        }
    })
    .expect("register immutable named script")
}

pub(super) fn output_dataset(node: &GraphNode) -> DatasetRef {
    match node {
        GraphNode::Extract(config) => config
            .output
            .dataset_ref
            .clone()
            .expect("extract output dataset"),
        _ => panic!("expected an extract node"),
    }
}

/// Seeds a sqlite connection in settings and ledger.db — no credential
/// needed, so the write-back path resolves it in-process.
pub(super) fn seed_connection(project_dir: &Path) {
    ledger_settings::config::save_connection(
        project_dir,
        &ledger_types::Connection {
            connection_id: String::from("conn"),
            label: String::from("sqlite"),
            kind: ledger_types::ConnectionKind::Sqlite,
            endpoint: String::from(":memory:"),
            credential_ref: String::new(),
            transport: Default::default(),
        },
    )
    .expect("save connections");
}

/// Seeds a running task_run row so dag_state persistence has a target.
pub(super) async fn seed_task_run(project_dir: &Path, task_run_id: &str) {
    seed_task_run_with_status(project_dir, task_run_id, ledger_db::TaskRunStatus::Running).await;
}

pub(super) async fn seed_task_run_with_status(
    project_dir: &Path,
    task_run_id: &str,
    status: ledger_db::TaskRunStatus,
) {
    let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
    let task_id = format!("task-{task_run_id}");
    ledger_db::insert_task(
        &pool,
        &ledger_db::TaskRow {
            task_id: task_id.clone(),
            name: String::from("Executor test"),
            command: String::new(),
            network: String::from("disabled"),
            origin_run_id: String::new(),
            provenance: None,
            description: String::from("Executor test"),
            description_revision: 0,
            dag: None,
            dag_description_revision: None,
            status: String::from("deliverable"),
            pinned: false,
            created_at: String::from("2026-12-01T00:00:00Z"),
        },
    )
    .await
    .expect("seed task");
    let row = TaskRunRow {
        task_run_id: task_run_id.to_string(),
        task_id: Some(task_id),
        phase: ledger_db::TaskRunPhase::Deliverable,
        status,
        inputs: None,
        initiated_by: serde_json::json!({"kind": "user"}),
        retry_of: None,
        started_at: String::from("2026-12-01T00:00:00Z"),
        finished_at: None,
        error_code: None,
        plan: None,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref: None,
    };
    ledger_db::insert_task_run(&pool, &row)
        .await
        .expect("seed task_run");
}

pub(super) fn imported_file_extract(
    project_dir: &Path,
    id: &str,
    path: &str,
    sha256: &str,
) -> GraphNode {
    let imported = crate::store::import_file(project_dir, &project_dir.join(path))
        .expect("import extract input");
    assert_eq!(imported.content_hash, sha256);
    let dataset = DatasetRef::ImportedFile {
        imported_file_id: imported.imported_file_id.clone(),
        sha256: imported.content_hash.clone(),
    };
    GraphNode::Extract(ExtractNodeConfig {
        id: id.to_string(),
        connector: ConnectorSource::ImportedFile {
            imported_file_id: imported.imported_file_id,
            sha256: imported.content_hash,
        },
        output: OutputPort {
            name: id.to_string(),
            dataset_ref: Some(dataset),
        },
    })
}

/// Stub host: serves the MCP kind and answers the tool call with its own
/// two-column result set, leaving the batch schema to be read from it.
#[derive(Default)]
pub(super) struct McpExtractStub {
    pub(super) arguments: std::sync::Mutex<Option<serde_json::Value>>,
}

#[async_trait::async_trait]
impl ConnectorClient for McpExtractStub {
    fn health(&self) -> ledger_connector_client::HostHealth {
        ledger_connector_client::HostHealth {
            protocol_version: ledger_connector_protocol::PROTOCOL_VERSION,
            connection_kinds: vec![ledger_types::ConnectionKind::Mcp],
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
        request: &ledger_connector_protocol::ExtractRequest,
    ) -> Result<
        ledger_connector_protocol::ExtractResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        assert!(
            request.schema.is_empty(),
            "a schema-on-read source must not be handed a declared schema"
        );
        *self.arguments.lock().expect("arguments") = request.arguments.clone();

        let columns = vec![
            ledger_types::ColumnSchema {
                name: String::from("id"),
                logical_type: ledger_types::LogicalType::Int64,
                nullable: false,
            },
            ledger_types::ColumnSchema {
                name: String::from("name"),
                logical_type: ledger_types::LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![vec![
            Some(ledger_types::ScalarValue::Int64(1)),
            Some(ledger_types::ScalarValue::String(String::from("a"))),
        ]];
        let path =
            Path::new(&request.staging_dir).join(format!("{}-0001.parquet", request.file_prefix));
        let batch = ledger_parquet_io::record_batch(&columns, &rows)
            .map_err(|error| stub_coded(error.to_string()))?;
        let mut sink = ledger_parquet_io::BatchSink::create(&path, &columns)
            .map_err(|error| stub_coded(error.to_string()))?;
        sink.write(&batch)
            .map_err(|error| stub_coded(error.to_string()))?;
        let summary = sink
            .finish()
            .map_err(|error| stub_coded(error.to_string()))?;
        Ok(ledger_connector_protocol::ExtractResponse {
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
            schema_hash: ledger_types::schema_hash(&columns)
                .map_err(|error| stub_coded(error.to_string()))?,
            watermark_after: None,
        })
    }
    async fn query(
        &self,
        _: &ledger_connector_protocol::QueryRequest,
    ) -> Result<
        ledger_connector_protocol::QueryResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        Err(stub_error())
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
        _: &ledger_connector_protocol::DeliverRequest,
    ) -> Result<
        ledger_connector_protocol::DeliverResponse,
        ledger_connector_client::ConnectorClientError,
    > {
        Err(stub_error())
    }
}

fn stub_coded(message: String) -> ledger_connector_client::ConnectorClientError {
    ledger_connector_client::ConnectorClientError::Coded {
        code: ErrorCode::Internal,
        message,
    }
}
