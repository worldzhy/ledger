use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};
use ledger_connector::{QueryOutput, QueryRequest as WireQueryRequest, QueryResponse};
use ledger_core::{
    ColumnInfo, ColumnSchema, ConnectionKind, ConnectionProfile, DbDriver, LogicalType,
    ScalarValue, TestOutcome, ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{head, parse_args, PreparedCall, Tool, ToolContext};
use crate::connector_client::ConnectorClient;
use crate::credentials::CredentialStore;
use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

const DEFAULT_MAX_ROWS: u32 = 10_000;
const HARD_MAX_ROWS: u32 = 50_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbQueryInput {
    pub connection_id: String,
    pub sql: String,
    #[serde(default)]
    pub params: Vec<serde_json::Value>,
    #[serde(default)]
    pub max_rows: Option<u32>,
}

impl DbQueryInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let connection = find_connection(ctx, &self.connection_id)?;
        if !connection.read_only {
            return Err(ToolError::InvalidRequest(String::from(
                "only read-only connections are supported",
            )));
        }
        let sql = self.sql.trim();
        if sql.is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "SQL must not be empty",
            )));
        }
        let max_rows = self
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS);
        let destination = crate::policy::destination_key(
            &connection.id,
            &connection.endpoint,
            &ctx.credentials
                .get(&connection.credential_ref)
                .unwrap_or_else(|_| connection.credential_ref.clone()),
        );
        Ok(PreparedCall {
            tool: String::from("db.query"),
            target: destination.clone(),
            category: ToolCategory::InboundRead,
            summary: format!("在 {} 上执行只读查询", connection.label),
            impact: format!(
                "最多返回 {max_rows} 行，结果写入会话产物目录；数据库内容不会整体复制到对话"
            ),
            reversible: true,
            fields: vec![
                format!(
                    "连接：{}（{}）",
                    connection.label,
                    connection.driver.label()
                ),
                format!("SQL：{}", head(sql, 200)),
                format!("参数：{} 个", self.params.len()),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            // Ad-hoc SQL has no catalogued resource; the grant covers the
            // whole connection, the same scope as the legacy destination key.
            policy: Some(super::PolicyScope {
                connection_id: connection.id.clone(),
                resource: String::from(ledger_core::ANY_RESOURCE),
                action: ledger_core::PolicyAction::Read,
                fingerprint: destination,
            }),
        })
    }
}

pub struct DbQueryTool {
    client: Arc<dyn ConnectorClient>,
}

impl DbQueryTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DbQueryTool {
    fn name(&self) -> &'static str {
        "db.query"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "db.query",
                "description": "Run a read-only SQL query against a configured database and save the result as a CSV file in the workspace. Returns row count, columns and the file path, never the data rows.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": {
                            "type": "string",
                            "description": "Identifier from the configured connections list."
                        },
                        "sql": {
                            "type": "string",
                            "description": "A single SELECT statement. PostgreSQL placeholders use $1, $2, ...; SQLite uses ?."
                        },
                        "params": {
                            "type": "array",
                            "description": "Positional parameters bound to the statement placeholders."
                        },
                        "maxRows": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 50000
                        }
                    },
                    "required": ["connectionId", "sql"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DbQueryInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DbQueryInput = parse_args(args)?;
        let connection = find_connection(ctx, &input.connection_id)?;
        if !connection.read_only {
            return Err(ToolError::InvalidRequest(String::from(
                "only read-only connections are supported",
            )));
        }
        let max_rows = input
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS) as u64;
        let destination = wire_connection(connection);
        if !self.client.health().serves(destination.kind) {
            return Err(data_error(
                ErrorCode::ConnectorUnavailable,
                format!(
                    "the connector host does not serve {} connections",
                    connection.driver.label()
                ),
            ));
        }

        let dsn = ctx.credentials.get(&connection.credential_ref)?;
        validate_credential(connection, &dsn)?;

        // The host streams Parquet; the tool keeps its CSV contract by
        // converting the one file it just read.
        let parquet = ctx.artifact_file(call_id, "query-result.parquet")?;
        let artifact = ctx.artifact_file(call_id, "query-result.csv")?;
        let request = WireQueryRequest {
            connection: destination,
            auth: Value::String(dsn),
            sql: input.sql,
            params: input.params,
            output: QueryOutput::Preview {
                path: parquet.to_string_lossy().into_owned(),
                max_rows,
            },
        };
        let response = match self.client.query(&request).await {
            Ok(response) => response,
            Err(error) => {
                let _ = tokio::fs::remove_file(&parquet).await;
                return Err(error);
            }
        };
        let truncated = match &response {
            QueryResponse::Preview { truncated, .. } => *truncated,
            QueryResponse::Materialized { .. } => false,
        };
        let rows = response.row_count();

        let (columns, values) = ledger_batch::read_table(&parquet).map_err(|error| {
            ToolError::Protocol(format!("cannot read the query result: {error}"))
        })?;
        let _ = tokio::fs::remove_file(&parquet).await;
        write_csv(&artifact, &columns, &values)?;

        let content_hash = store::hash_file(&artifact)?;
        let bytes_out = std::fs::metadata(&artifact).map(|m| m.len()).unwrap_or(0);
        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(ctx.relative(&artifact)),
            bytes_in: 0,
            bytes_out,
            content_hash: Some(content_hash),
            row_count: Some(rows),
            columns: columns
                .iter()
                .map(|column| ColumnInfo {
                    name: column.name.clone(),
                    kind: String::from(logical_label(&column.logical_type)),
                })
                .collect(),
            truncated,
            status_code: None,
            text: None,
            run: None,
            duration_ms: 0,
        })
    }
}

fn find_connection<'a>(ctx: &'a ToolContext, id: &str) -> Result<&'a ConnectionProfile, ToolError> {
    ctx.connections
        .iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| {
            ToolError::InvalidRequest(format!(
                "unknown connection `{id}`; add it to the workspace configuration first"
            ))
        })
}

pub(crate) fn wire_connection(profile: &ConnectionProfile) -> ledger_core::Connection {
    ledger_core::Connection {
        connection_id: profile.id.clone(),
        kind: match profile.driver {
            DbDriver::Sqlite => ConnectionKind::Sqlite,
            DbDriver::Postgres => ConnectionKind::Postgres,
            DbDriver::S3 => ConnectionKind::S3,
            DbDriver::Http => ConnectionKind::Http,
            DbDriver::Snowflake => ConnectionKind::Snowflake,
        },
        label: profile.label.clone(),
        endpoint: profile.endpoint.clone(),
        credential_ref: profile.credential_ref.clone(),
        read_only: profile.read_only,
        created_at: String::new(),
    }
}

/// The connector needs the address; SQL profiles keep it in the DSN instead.
pub fn validate_endpoint(connection: &ConnectionProfile) -> Result<(), ToolError> {
    match connection.driver {
        DbDriver::Sqlite | DbDriver::Postgres => Ok(()),
        DbDriver::S3 => {
            let bucket = connection
                .endpoint
                .trim()
                .strip_prefix("s3://")
                .unwrap_or("");
            if bucket.trim_matches('/').is_empty() {
                return Err(ToolError::InvalidRequest(String::from(
                    "an S3 endpoint must look like `s3://bucket[/prefix]`",
                )));
            }
            Ok(())
        }
        DbDriver::Http => {
            let endpoint = connection.endpoint.trim();
            if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
                return Err(ToolError::InvalidRequest(String::from(
                    "an HTTP endpoint must be an absolute http:// or https:// URL",
                )));
            }
            Ok(())
        }
        DbDriver::Snowflake => {
            if !connection.endpoint.trim().starts_with("https://") {
                return Err(ToolError::InvalidRequest(String::from(
                    "a Snowflake endpoint must be an absolute https:// account URL",
                )));
            }
            Ok(())
        }
    }
}

/// Validates the credential material stored in the keychain.
///
/// HTTP credentials are optional, so an empty value is accepted for that
/// driver; S3 always needs an access key pair.
pub fn validate_credential(
    connection: &ConnectionProfile,
    material: &str,
) -> Result<(), ToolError> {
    match connection.driver {
        DbDriver::Sqlite => {
            if !material.starts_with("sqlite:") || !material.contains("mode=ro") {
                return Err(ToolError::InvalidRequest(String::from(
                    "SQLite DSN must start with `sqlite:` and include `mode=ro`",
                )));
            }
        }
        DbDriver::Postgres => {
            if !(material.starts_with("postgres://") || material.starts_with("postgresql://")) {
                return Err(ToolError::InvalidRequest(String::from(
                    "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
                )));
            }
        }
        DbDriver::S3 => {
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from(
                    "S3 credentials must be a JSON object with `accessKeyId` and `secretAccessKey`",
                ))
            })?;
            let object = value.as_object().ok_or_else(|| {
                ToolError::InvalidRequest(String::from(
                    "S3 credentials must be a JSON object with `accessKeyId` and `secretAccessKey`",
                ))
            })?;
            for key in ["accessKeyId", "secretAccessKey"] {
                let present = object
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                if !present {
                    return Err(ToolError::InvalidRequest(format!(
                        "S3 credentials must include a non-empty `{key}`"
                    )));
                }
            }
        }
        DbDriver::Http => {
            if material.trim().is_empty() {
                return Ok(());
            }
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from("HTTP credentials must be a JSON object"))
            })?;
            if !value.is_object() {
                return Err(ToolError::InvalidRequest(String::from(
                    "HTTP credentials must be a JSON object",
                )));
            }
        }
        DbDriver::Snowflake => {
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from(
                    "Snowflake credentials must be a JSON object with `token`, `database` and `schema`",
                ))
            })?;
            let object = value.as_object().ok_or_else(|| {
                ToolError::InvalidRequest(String::from(
                    "Snowflake credentials must be a JSON object with `token`, `database` and `schema`",
                ))
            })?;
            for key in ["token", "database", "schema"] {
                let present = object
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                if !present {
                    return Err(ToolError::InvalidRequest(format!(
                        "Snowflake credentials must include a non-empty `{key}`"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Renders the Parquet result as the CSV artifact the tool has always returned.
fn write_csv(
    path: &std::path::Path,
    columns: &[ColumnSchema],
    rows: &[Vec<Option<ScalarValue>>],
) -> Result<(), ToolError> {
    let mut writer = csv::WriterBuilder::new()
        .from_path(path)
        .map_err(|error| ToolError::Protocol(format!("cannot write result file: {error}")))?;
    writer
        .write_record(columns.iter().map(|column| column.name.as_str()))
        .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))?;
    for row in rows {
        let record: Vec<String> = row.iter().map(cell).collect();
        writer
            .write_record(record)
            .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))?;
    }
    writer
        .flush()
        .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))
}

fn cell(value: &Option<ScalarValue>) -> String {
    match value {
        None => String::new(),
        Some(ScalarValue::Boolean(value)) => value.to_string(),
        Some(ScalarValue::Int64(value)) => value.to_string(),
        Some(ScalarValue::Double(value)) => value.to_string(),
        Some(ScalarValue::Decimal { unscaled, scale }) => decimal_text(*unscaled, *scale),
        Some(ScalarValue::String(value)) => value.clone(),
        Some(ScalarValue::Binary(value)) => format!("<{} bytes>", value.len()),
        Some(ScalarValue::Date(days)) => date_text(*days),
        Some(ScalarValue::TimestampWithTimezone(micros)) => timestamp_text(*micros, true),
        Some(ScalarValue::TimestampWithoutTimezone(micros)) => timestamp_text(*micros, false),
    }
}

fn decimal_text(unscaled: i128, scale: i32) -> String {
    if scale <= 0 {
        return 10i128
            .checked_pow((-scale) as u32)
            .and_then(|factor| unscaled.checked_mul(factor))
            .map(|value| value.to_string())
            .unwrap_or_else(|| unscaled.to_string());
    }
    let scale = scale as usize;
    let digits = unscaled.unsigned_abs().to_string();
    let (integer, fraction) = if digits.len() > scale {
        (
            digits[..digits.len() - scale].to_string(),
            digits[digits.len() - scale..].to_string(),
        )
    } else {
        (
            String::from("0"),
            format!("{digits:0>width$}", width = scale),
        )
    };
    let sign = if unscaled < 0 { "-" } else { "" };
    format!("{sign}{integer}.{fraction}")
}

fn date_text(days: i32) -> String {
    NaiveDate::from_ymd_opt(1970, 1, 1)
        .and_then(|epoch| epoch.checked_add_signed(ChronoDuration::days(days.into())))
        .map(|date| date.to_string())
        .unwrap_or_default()
}

fn timestamp_text(micros: i64, with_timezone: bool) -> String {
    match DateTime::<Utc>::from_timestamp_micros(micros) {
        Some(value) if with_timezone => value.to_rfc3339_opts(SecondsFormat::Micros, true),
        Some(value) => value.naive_utc().to_string(),
        None => String::new(),
    }
}

fn logical_label(logical: &LogicalType) -> &'static str {
    match logical {
        LogicalType::Boolean => "boolean",
        LogicalType::Int64 => "int64",
        LogicalType::Double => "double",
        LogicalType::Decimal { .. } => "decimal",
        LogicalType::String => "string",
        LogicalType::Binary => "binary",
        LogicalType::Date => "date",
        LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

/// Connects and runs a trivial check through the connector host: a read-only
/// query for SQL drivers, metadata discovery for S3 and HTTP.
pub async fn test(
    connection: &ConnectionProfile,
    credentials: &dyn CredentialStore,
    connector: &dyn ConnectorClient,
) -> TestOutcome {
    let result = async {
        let material = if connection.credential_ref.trim().is_empty() {
            String::new()
        } else {
            credentials.get(&connection.credential_ref)?
        };
        validate_endpoint(connection)?;
        validate_credential(connection, &material)?;
        let wire = wire_connection(connection);
        if !connector.health().serves(wire.kind) {
            return Err(data_error(
                ErrorCode::ConnectorUnavailable,
                format!(
                    "the connector host does not serve {} connections",
                    connection.driver.label()
                ),
            ));
        }

        match connection.driver {
            DbDriver::Sqlite | DbDriver::Postgres => {
                let path = std::env::temp_dir().join(format!(
                    "ledger-connection-test-{}-{}.parquet",
                    std::process::id(),
                    uuid::Uuid::new_v4()
                ));
                let request = WireQueryRequest {
                    connection: wire,
                    auth: Value::String(material),
                    sql: String::from("SELECT 1"),
                    params: Vec::new(),
                    output: QueryOutput::Preview {
                        path: path.to_string_lossy().into_owned(),
                        max_rows: 1,
                    },
                };
                let outcome = connector.query(&request).await;
                let _ = tokio::fs::remove_file(&path).await;
                outcome?;
                Ok(String::from("连接可用，只读查询返回 1"))
            }
            DbDriver::S3 | DbDriver::Http | DbDriver::Snowflake => {
                let catalog = connector.discover(&wire, &material).await?;
                Ok(format!("连接可用，发现 {} 个资源", catalog.resources.len()))
            }
        }
    }
    .await;

    match result {
        Ok(detail) => TestOutcome { ok: true, detail },
        Err(error) => TestOutcome {
            ok: false,
            detail: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector_client::{ConnectorClient, HostHealth};
    use crate::credentials::MemoryStore;
    use async_trait::async_trait;
    use ledger_batch::{record_batch, BatchSink, Row};
    use ledger_connector::{ExtractRequest, ExtractResponse};
    use ledger_core::{Catalog, ModelSettings, Resource, ResourceKind, WriteMode};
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
        assert!(
            validate_credential(&profile, r#"{"accessKeyId":"a","secretAccessKey":"b"}"#).is_ok()
        );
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
        assert!(
            validate_credential(&profile, r#"{"token":"pat","database":"ANALYTICS"}"#).is_err()
        );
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
}
