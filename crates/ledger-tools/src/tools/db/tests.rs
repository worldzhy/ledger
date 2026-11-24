use super::*;
use crate::connector_client::{ConnectorClient, HostHealth};
use crate::credentials::MemoryStore;
use async_trait::async_trait;
use ledger_batch::{record_batch, BatchSink, Row};
use ledger_connector::{ExtractRequest, ExtractResponse};
use ledger_core::{Catalog, ConnectionKind, ModelSettings, Resource, ResourceKind, WriteMode};
use std::sync::Mutex;

struct FakeConnector {
    columns: Vec<ColumnSchema>,
    rows: Vec<Row>,
    seen_params: Mutex<Vec<Vec<Value>>>,
}

#[async_trait]
impl ConnectorClient for FakeConnector {
    fn health(&self) -> HostHealth {
        HostHealth {
            protocol_version: 1,
            connection_kinds: vec![ConnectionKind::Postgres],
        }
    }

    async fn discover(
        &self,
        _connection: &ledger_core::Connection,
        _auth: &str,
    ) -> Result<Catalog, ToolError> {
        Err(data_error(ErrorCode::ConnectorUnavailable, "not needed"))
    }

    async fn extract(&self, _request: &ExtractRequest) -> Result<ExtractResponse, ToolError> {
        Err(data_error(ErrorCode::ConnectorUnavailable, "not needed"))
    }

    async fn query(&self, request: &WireQueryRequest) -> Result<QueryResponse, ToolError> {
        self.seen_params
            .lock()
            .expect("params")
            .push(request.params.clone());
        let path = std::path::PathBuf::from(request.output.path());
        let mut sink = BatchSink::create(&path, &self.columns)
            .map_err(|error| ToolError::Protocol(error.to_string()))?;
        let batch = record_batch(&self.columns, &self.rows)
            .map_err(|error| ToolError::Protocol(error.to_string()))?;
        sink.write(&batch)
            .map_err(|error| ToolError::Protocol(error.to_string()))?;
        sink.finish()
            .map_err(|error| ToolError::Protocol(error.to_string()))?;
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        let sha256 = store::hash_file(&path)?;
        Ok(QueryResponse::Preview {
            columns: self.columns.clone(),
            row_count: self.rows.len() as u64,
            bytes,
            truncated: false,
            sha256,
        })
    }
}

fn context(workspace: &std::path::Path, driver: DbDriver) -> ToolContext {
    let artifact_dir = workspace
        .join(".ledger")
        .join("sessions")
        .join("test-session")
        .join("artifacts");
    std::fs::create_dir_all(&artifact_dir).expect("artifacts");
    let credentials = Arc::new(MemoryStore::default());
    credentials
        .set("db-ref", "postgres://localhost/ledger")
        .expect("store dsn");
    ToolContext {
        workspace: workspace.to_path_buf(),
        session_id: String::from("test-session"),
        artifact_dir,
        credentials,
        http: reqwest::Client::new(),
        model_settings: ModelSettings::default(),
        connections: vec![ConnectionProfile {
            id: String::from("local"),
            label: String::from("Local"),
            driver,
            read_only: true,
            endpoint: String::new(),
            credential_ref: String::from("db-ref"),
        }],
    }
}

#[tokio::test]
async fn a_query_is_forwarded_and_rendered_as_csv() {
    let directory = tempfile::tempdir().expect("temp dir");
    let context = context(directory.path(), DbDriver::Postgres);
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
        vec![Some(ScalarValue::Int64(2)), None],
    ];
    let connector = Arc::new(FakeConnector {
        columns,
        rows,
        seen_params: Mutex::new(Vec::new()),
    });
    let tool = DbQueryTool::new(connector.clone());
    let args = json!({
        "connectionId": "local",
        "sql": "SELECT id, name FROM items WHERE id > $1",
        "params": [0],
    });
    let result = tool
        .execute(&args, &context, "call-1")
        .await
        .expect("query");
    assert_eq!(result.status, ToolStatus::Succeeded);
    assert_eq!(result.row_count, Some(2));
    assert_eq!(result.columns.len(), 2);
    let artifact = directory
        .path()
        .join(result.artifact_path.as_deref().expect("artifact"));
    let csv = std::fs::read_to_string(artifact).expect("csv");
    assert!(csv.contains("id,name"));
    assert!(csv.contains("1,a"));
    assert!(csv.contains("2,"));
    assert_eq!(
        connector.seen_params.lock().expect("params").as_slice(),
        &[vec![json!(0)]]
    );
}

#[tokio::test]
async fn a_sqlite_profile_is_refused_without_a_sqlite_connector() {
    let directory = tempfile::tempdir().expect("temp dir");
    let context = context(directory.path(), DbDriver::Sqlite);
    let connector = Arc::new(FakeConnector {
        columns: Vec::new(),
        rows: Vec::new(),
        seen_params: Mutex::new(Vec::new()),
    });
    let tool = DbQueryTool::new(connector);
    let args = json!({
        "connectionId": "local",
        "sql": "SELECT 1",
    });
    let error = tool
        .execute(&args, &context, "call-1")
        .await
        .expect_err("sqlite is not served");
    assert!(error.to_string().contains("does not serve SQLite"));
}

#[test]
fn decimals_render_without_losing_scale() {
    assert_eq!(decimal_text(1234, 2), "12.34");
    assert_eq!(decimal_text(-1234, 2), "-12.34");
    assert_eq!(decimal_text(5, 2), "0.05");
    assert_eq!(decimal_text(12_000, 2), "120.00");
    assert_eq!(decimal_text(3, -2), "300");
}

fn non_sql_profile(driver: DbDriver, endpoint: &str) -> ConnectionProfile {
    ConnectionProfile {
        id: String::from("source"),
        label: String::from("Source"),
        driver,
        read_only: true,
        endpoint: endpoint.to_string(),
        credential_ref: String::from("source-ref"),
    }
}

#[test]
fn s3_endpoints_and_credentials_are_validated() {
    let profile = non_sql_profile(DbDriver::S3, "s3://bucket/prefix");
    assert!(validate_endpoint(&profile).is_ok());
    assert!(validate_credential(&profile, r#"{"accessKeyId":"a","secretAccessKey":"b"}"#).is_ok());
    assert!(validate_credential(&profile, r#"{"accessKeyId":"a"}"#).is_err());
    assert!(validate_credential(&profile, "not json").is_err());

    assert!(validate_endpoint(&non_sql_profile(DbDriver::S3, "https://bucket")).is_err());
}

#[test]
fn http_endpoints_are_required_and_credentials_are_optional() {
    let profile = non_sql_profile(DbDriver::Http, "https://api.example.com/v1/orders");
    assert!(validate_endpoint(&profile).is_ok());
    assert!(validate_credential(&profile, "").is_ok());
    assert!(validate_credential(&profile, r#"{"bearer":"token"}"#).is_ok());
    assert!(validate_credential(&profile, "token").is_err());

    assert!(validate_endpoint(&non_sql_profile(DbDriver::Http, "ftp://example.com")).is_err());
}

#[test]
fn snowflake_endpoints_and_credentials_are_validated() {
    let profile = non_sql_profile(
        DbDriver::Snowflake,
        "https://acme-xy12345.snowflakecomputing.com",
    );
    assert!(validate_endpoint(&profile).is_ok());
    assert!(validate_endpoint(&non_sql_profile(
        DbDriver::Snowflake,
        "http://acme-xy12345.snowflakecomputing.com"
    ))
    .is_err());

    assert!(validate_credential(
        &profile,
        r#"{"token":"pat","database":"ANALYTICS","schema":"PUBLIC"}"#
    )
    .is_ok());
    assert!(validate_credential(&profile, r#"{"token":"pat","database":"ANALYTICS"}"#).is_err());
    assert!(validate_credential(
        &profile,
        r#"{"token":"  ","database":"ANALYTICS","schema":"PUBLIC"}"#
    )
    .is_err());
    assert!(validate_credential(&profile, "").is_err());
    assert!(validate_credential(&profile, "not json").is_err());
}

struct DiscoveryConnector {
    kinds: Vec<ConnectionKind>,
}

#[async_trait]
impl ConnectorClient for DiscoveryConnector {
    fn health(&self) -> HostHealth {
        HostHealth {
            protocol_version: 1,
            connection_kinds: self.kinds.clone(),
        }
    }

    async fn discover(
        &self,
        connection: &ledger_core::Connection,
        _auth: &str,
    ) -> Result<Catalog, ToolError> {
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources: vec![Resource {
                resource: String::from("s3://bucket/part.parquet"),
                kind: ResourceKind::ObjectPrefix,
                write_mode: WriteMode::Replace,
                schema: None,
                primary_key: Vec::new(),
            }],
            discovered_at: String::from("2026-01-01T00:00:00Z"),
            fingerprint: String::from("fingerprint"),
        })
    }

    async fn extract(&self, _request: &ExtractRequest) -> Result<ExtractResponse, ToolError> {
        Err(data_error(ErrorCode::ConnectorUnavailable, "not needed"))
    }

    async fn query(&self, _request: &WireQueryRequest) -> Result<QueryResponse, ToolError> {
        Err(data_error(ErrorCode::ConnectorUnavailable, "not needed"))
    }
}

#[tokio::test]
async fn testing_a_non_sql_connection_discovers_resources() {
    let directory = tempfile::tempdir().expect("temp dir");
    let context = context(directory.path(), DbDriver::S3);
    context
        .credentials
        .set("source-ref", r#"{"accessKeyId":"a","secretAccessKey":"b"}"#)
        .expect("store credentials");
    let profile = non_sql_profile(DbDriver::S3, "s3://bucket/prefix");
    let connector = DiscoveryConnector {
        kinds: vec![ConnectionKind::S3],
    };

    let outcome = test(&profile, context.credentials.as_ref(), &connector).await;
    assert!(outcome.ok, "{}", outcome.detail);
    assert!(outcome.detail.contains("1 个资源"));
}

#[tokio::test]
async fn testing_a_snowflake_connection_discovers_resources() {
    let directory = tempfile::tempdir().expect("temp dir");
    let context = context(directory.path(), DbDriver::Snowflake);
    context
        .credentials
        .set(
            "source-ref",
            r#"{"token":"pat","database":"ANALYTICS","schema":"PUBLIC"}"#,
        )
        .expect("store credentials");
    let profile = non_sql_profile(
        DbDriver::Snowflake,
        "https://acme-xy12345.snowflakecomputing.com",
    );
    let connector = DiscoveryConnector {
        kinds: vec![ConnectionKind::Snowflake],
    };

    let outcome = test(&profile, context.credentials.as_ref(), &connector).await;
    assert!(outcome.ok, "{}", outcome.detail);
    assert!(outcome.detail.contains("1 个资源"));
}
