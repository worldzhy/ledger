use super::*;

use async_trait::async_trait;
use ledger_parquet_io::{record_batch, BatchSink};
use ledger_types::{
    Catalog, ColumnSchema, ConnectionKind, LogicalType, ResourceKind, ScalarValue, WriteMode,
};

fn coded(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
    ConnectorClientError::Coded {
        code,
        message: message.into(),
    }
}

struct FakeClient {
    schema: Vec<ColumnSchema>,
    rows: Vec<Vec<Option<ScalarValue>>>,
    fail: bool,
    extra_file: bool,
    wrong_schema_hash: bool,
}

impl Default for FakeClient {
    fn default() -> Self {
        Self {
            schema: schema(),
            rows: rows(),
            fail: false,
            extra_file: false,
            wrong_schema_hash: false,
        }
    }
}

#[async_trait]
impl ConnectorClient for FakeClient {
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
            resources: Vec::new(),
            discovered_at: store::now(),
            fingerprint: String::from("fake"),
        })
    }

    async fn extract(
        &self,
        request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError> {
        if self.fail {
            return Err(coded(ErrorCode::ResourceNotFound, "fake failure"));
        }
        let staging = std::path::Path::new(&request.staging_dir);
        let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
        let batch = record_batch(&self.schema, &self.rows)
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let mut sink = BatchSink::create(&path, &self.schema)
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        sink.write(&batch)
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let summary = sink
            .finish()
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        if self.extra_file {
            let extra = staging.join(format!("{}-0002.parquet", request.file_prefix));
            std::fs::copy(&path, &extra)?;
        }
        let schema_hash = if self.wrong_schema_hash {
            String::from("00")
        } else {
            schema_hash(&self.schema)
                .map_err(|error| coded(ErrorCode::SchemaMismatch, error.to_string()))?
        };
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
            schema_hash,
            watermark_after: Some(serde_json::json!({ "offset": self.rows.len() })),
        })
    }

    async fn query(
        &self,
        _request: &ledger_connector_protocol::QueryRequest,
    ) -> Result<ledger_connector_protocol::QueryResponse, ConnectorClientError> {
        Err(coded(ErrorCode::Internal, "fake client does not query"))
    }

    async fn call_tool(
        &self,
        _request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<ledger_connector_protocol::CallToolResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake client does not call tools",
        ))
    }

    async fn write_back(
        &self,
        _request: &ledger_connector_protocol::WriteBackRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake client does not write back",
        ))
    }

    async fn restore(
        &self,
        _request: &ledger_connector_protocol::RestoreRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake client does not restore",
        ))
    }
}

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

fn connection(id: &str) -> Connection {
    Connection {
        connection_id: id.to_string(),
        kind: ConnectionKind::Sqlite,
        label: String::from("fake"),
        endpoint: String::from("memory"),
        credential_ref: String::new(),
        transport: Default::default(),
    }
}

fn resource() -> Resource {
    Resource {
        resource: String::from("orders"),
        kind: ResourceKind::Table,
        write_mode: WriteMode::Replace,
        schema: Some(schema()),
        primary_key: vec![String::from("id")],
    }
}

fn rows() -> Vec<Vec<Option<ScalarValue>>> {
    vec![
        vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("a"))),
        ],
        vec![
            Some(ScalarValue::Int64(2)),
            Some(ScalarValue::String(String::from("b"))),
        ],
    ]
}

fn params<'a>(connection: &'a Connection, resource: &'a Resource) -> ExtractParams<'a> {
    ExtractParams {
        connection,
        resource,
        watermark: None,
        initiator: Initiator::Manual,
        retry_of: None,
        run_id: None,
    }
}

#[tokio::test]
async fn extraction_commits_a_verified_batch_and_writes_the_watermark() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let connection = connection("fake-abc123");
    let resource = resource();

    let record = extract(
        project_dir,
        &FakeClient::default(),
        "",
        &params(&connection, &resource),
    )
    .await
    .expect("extract");
    assert_eq!(record.status, ExtractionStatus::Committed);
    assert_eq!(record.row_count, 2);
    assert_eq!(record.content_hash.len(), 64);
    assert_eq!(record.primary_key, vec![String::from("id")]);
    assert_eq!(record.files.len(), 1);

    let directory = dataset::extraction_dir(
        project_dir,
        &connection.connection_id,
        &resource.resource,
        &record.extraction_id,
    )
    .expect("dir");
    assert!(dataset::extraction_is_visible(&directory));
    assert_eq!(
        std::fs::read_dir(&directory).expect("entries").count(),
        2,
        "only the manifest and the part file survive"
    );

    let watermarks = dataset::read_connection_watermarks(project_dir, &connection.connection_id)
        .expect("watermarks");
    assert_eq!(watermarks.watermarks.len(), 1);
    assert_eq!(
        watermarks.watermarks[0].last_extraction_id.as_deref(),
        Some(record.extraction_id.as_str())
    );
}

#[tokio::test]
async fn duplicate_keys_leave_a_failed_manifest_without_data() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let connection = connection("fake-def456");
    let resource = resource();
    let client = FakeClient {
        rows: vec![
            vec![Some(ScalarValue::Int64(1)), None],
            vec![Some(ScalarValue::Int64(1)), None],
        ],
        ..FakeClient::default()
    };

    let error = extract(project_dir, &client, "", &params(&connection, &resource))
        .await
        .expect_err("duplicate");
    assert_eq!(error.error_code(), ErrorCode::DuplicateKey);

    let batch = failed_batch(project_dir, &connection, "orders");
    let record = dataset::read_extraction_manifest(&batch).expect("manifest");
    assert_eq!(record.status, ExtractionStatus::Failed);
    assert!(record.files.is_empty());
    assert_eq!(std::fs::read_dir(&batch).expect("entries").count(), 1);
}

#[tokio::test]
async fn a_host_file_the_response_does_not_list_fails_the_batch() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let connection = connection("fake-jkl012");
    let resource = resource();
    let client = FakeClient {
        extra_file: true,
        ..FakeClient::default()
    };

    let error = extract(project_dir, &client, "", &params(&connection, &resource))
        .await
        .expect_err("extra file");
    assert_eq!(error.error_code(), ErrorCode::Internal);

    let batch = failed_batch(project_dir, &connection, "orders");
    let record = dataset::read_extraction_manifest(&batch).expect("manifest");
    assert_eq!(record.status, ExtractionStatus::Failed);
    assert_eq!(std::fs::read_dir(&batch).expect("entries").count(), 1);
}

#[tokio::test]
async fn a_reported_schema_that_disagrees_with_the_request_fails_the_batch() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let connection = connection("fake-mno345");
    let resource = resource();
    let client = FakeClient {
        wrong_schema_hash: true,
        ..FakeClient::default()
    };

    let error = extract(project_dir, &client, "", &params(&connection, &resource))
        .await
        .expect_err("schema hash");
    assert_eq!(error.error_code(), ErrorCode::SchemaMismatch);

    let batch = failed_batch(project_dir, &connection, "orders");
    assert_eq!(
        dataset::read_extraction_manifest(&batch)
            .expect("manifest")
            .status,
        ExtractionStatus::Failed
    );
}

#[tokio::test]
async fn busy_resource_reports_read_busy() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let connection = connection("fake-ghi789");
    let resource = resource();

    let guard = dataset::ResourceLocks::global()
        .try_acquire(&connection.connection_id, &resource.resource)
        .expect("lock");
    let error = extract(
        project_dir,
        &FakeClient::default(),
        "",
        &params(&connection, &resource),
    )
    .await
    .expect_err("busy");
    assert_eq!(error.error_code(), ErrorCode::ReadBusy);
    drop(guard);
}

fn failed_batch(project_dir: &Path, connection: &Connection, resource: &str) -> std::path::PathBuf {
    std::fs::read_dir(
        dataset::extractions_root(project_dir)
            .join(&connection.connection_id)
            .join(resource),
    )
    .expect("entries")
    .filter_map(Result::ok)
    .map(|entry| entry.path())
    .find(|path| path.join(dataset::MANIFEST_FILE).is_file())
    .expect("failed batch")
}
