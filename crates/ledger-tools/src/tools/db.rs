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

mod validate;

pub use validate::{validate_credential, validate_endpoint};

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

pub(crate) fn cell(value: &Option<ScalarValue>) -> String {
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
mod tests;
