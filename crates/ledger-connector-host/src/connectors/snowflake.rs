//! Snowflake connector over the REST SQL API.
//!
//! One connection is one schema: discovery lists the tables of the schema in
//! the credential file, extraction reads a full snapshot of one table, and
//! results are downloaded partition by partition. Authentication is a
//! programmatic access token (PAT); no native driver is involved.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ledger_batch::{record_batch, BatchSink};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, ConnectionKind, ConnectionTransport,
    LogicalType, Resource, ResourceKind, ScalarValue, WriteMode,
};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ReadOutcome, ResolvedAuth, RowStream,
};

/// Server-side statement timeout; the host deadline still cancels locally.
const STATEMENT_TIMEOUT_SECONDS: u64 = 300;
/// Delay between polls of an asynchronous statement.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Snowflake reports an oversized result with this code in an otherwise 200
/// response.
const RESULT_TOO_LARGE: &str = "391908";

/// Snowflake SQL API connector.
pub struct Snowflake;

#[async_trait]
impl Connector for Snowflake {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Snowflake
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        // A Snowflake connection whose transport is `Mcp` is delegated to the
        // Snowflake MCP server instead of the direct REST SQL API
        // (ADR-020 decision two: the transport is chosen per connection).
        if matches!(connection.transport, ConnectionTransport::Mcp { .. }) {
            return super::mcp::McpSource.discover(connection, auth).await;
        }
        require_read_only(connection)?;
        let credentials = Credentials::parse(auth)?;
        let client = session(&connection.endpoint, &credentials)?;

        let columns = client
            .execute(
                &format!(
                    "SELECT table_name, column_name, data_type, numeric_precision, numeric_scale, is_nullable \
                     FROM {}.INFORMATION_SCHEMA.COLUMNS \
                     WHERE table_schema = ? ORDER BY table_name, ordinal_position",
                    quote(&credentials.database)
                ),
                Some(text_binding(&credentials.schema)),
            )
            .await?;

        let mut tables: BTreeMap<String, Vec<ColumnSchema>> = BTreeMap::new();
        let mut unsupported: HashSet<String> = HashSet::new();
        for row in &columns.rows {
            let Some(table) = text(cell(row, 0)?) else {
                continue;
            };
            let Some(name) = text(cell(row, 1)?) else {
                continue;
            };
            if table.contains('.') || name.contains('.') {
                continue;
            }
            if unsupported.contains(&table) {
                continue;
            }
            let data_type = text(cell(row, 2)?).unwrap_or_default();
            let precision = number(cell(row, 3)?);
            let scale = signed(cell(row, 4)?);
            let nullable = text(cell(row, 5)?)
                .map(|value| value.eq_ignore_ascii_case("YES"))
                .unwrap_or(true);
            let Some(logical_type) = column_type(&data_type, precision, scale) else {
                unsupported.insert(table);
                continue;
            };
            tables.entry(table).or_default().push(ColumnSchema {
                name,
                logical_type,
                nullable,
            });
        }
        for table in unsupported {
            tables.remove(&table);
        }

        let primary_keys = client
            .execute(
                &format!(
                    "SELECT tc.table_name, kcu.column_name \
                     FROM {}.INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc \
                     JOIN {}.INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu \
                       ON kcu.constraint_name = tc.constraint_name \
                      AND kcu.constraint_schema = tc.constraint_schema \
                     WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = ? \
                     ORDER BY tc.table_name, kcu.ordinal_position",
                    quote(&credentials.database),
                    quote(&credentials.database)
                ),
                Some(text_binding(&credentials.schema)),
            )
            .await?;
        let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in &primary_keys.rows {
            let Some(table) = text(cell(row, 0)?) else {
                continue;
            };
            if let Some(name) = text(cell(row, 1)?) {
                keys.entry(table).or_default().push(name);
            }
        }

        let mut resources = Vec::with_capacity(tables.len());
        for (table, columns) in tables {
            if columns.is_empty() {
                continue;
            }
            resources.push(Resource {
                resource: format!("{}.{}.{}", credentials.database, credentials.schema, table),
                kind: ResourceKind::Table,
                write_mode: WriteMode::Replace,
                schema: Some(columns),
                primary_key: keys.remove(&table).unwrap_or_default(),
            });
        }

        let fingerprint = sha256_hex(&serde_json::to_vec(&resources).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("catalog encoding failed: {error}"),
            )
        })?);
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources,
            discovered_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            fingerprint,
        })
    }

    async fn read(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ReadOutcome, ConnectorError> {
        if matches!(
            request.connection.transport,
            ConnectionTransport::Mcp { .. }
        ) {
            return super::mcp::McpSource.read(request, auth, sink).await;
        }
        require_read_only(request.connection)?;
        if request.schema.is_empty() {
            return Err(invalid("extraction requires a non-empty schema"));
        }
        let credentials = Credentials::parse(auth)?;
        let client = session(&request.connection.endpoint, &credentials)?;
        let (database, schema, table) = split_resource(request.resource)?;

        let projection = request
            .schema
            .iter()
            .map(|column| format!("TO_VARCHAR({})", quote(&column.name)))
            .collect::<Vec<_>>()
            .join(", ");
        // Replace resources are read as one full snapshot; a stored cursor is
        // not applied.
        let statement = format!(
            "SELECT {projection} FROM {}.{}.{}",
            quote(database),
            quote(schema),
            quote(table)
        );
        let result = client.execute(&statement, None).await?;

        let schema = request.schema;
        let mut stream = RowStream::new();
        for row in &result.rows {
            if row.len() != schema.len() {
                return Err(ConnectorError::new(
                    ErrorCode::TypeMismatch,
                    format!(
                        "row has {} values but the schema declares {}",
                        row.len(),
                        schema.len()
                    ),
                ));
            }
            let mut values = Vec::with_capacity(schema.len());
            for (index, column) in schema.iter().enumerate() {
                values.push(convert(cell(row, index)?, column)?);
            }
            stream.push(values, |rows| {
                let batch = record_batch(schema, rows).map_err(batch_failure)?;
                sink.write(&batch).map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
        }
        stream.finish(|rows| {
            let batch = record_batch(schema, rows).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })?;
        Ok(ReadOutcome::default())
    }

    async fn query(
        &self,
        _request: &QueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "Snowflake connections support discovery and extraction only",
        ))
    }
}

/// Programmatic access token plus the session context of one connection.
#[derive(Deserialize)]
struct Credentials {
    token: String,
    database: String,
    schema: String,
    #[serde(default)]
    warehouse: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

impl Credentials {
    fn parse(auth: &ResolvedAuth) -> Result<Self, ConnectorError> {
        let credentials: Self = serde_json::from_str(&auth.material).map_err(|_| {
            invalid(
                "Snowflake credentials must be a JSON object with `token`, `database` and `schema`",
            )
        })?;
        if credentials.token.trim().is_empty()
            || credentials.database.trim().is_empty()
            || credentials.schema.trim().is_empty()
        {
            return Err(invalid(
                "Snowflake credentials need a non-empty `token`, `database` and `schema`",
            ));
        }
        Ok(credentials)
    }

    fn context(&self) -> Value {
        let mut context = json!({
            "database": self.database,
            "schema": self.schema,
        });
        let object = context.as_object_mut().expect("object");
        if let Some(warehouse) = &self.warehouse {
            object.insert(String::from("warehouse"), json!(warehouse));
        }
        if let Some(role) = &self.role {
            object.insert(String::from("role"), json!(role));
        }
        context
    }
}

/// One HTTP session bound to an endpoint and a credential.
struct Session {
    client: Client,
    statements: String,
    headers: HeaderMap,
    context: Value,
}

impl Session {
    /// Executes one statement and returns every row of every partition.
    async fn execute(
        &self,
        statement: &str,
        bindings: Option<Value>,
    ) -> Result<ResultSet, ConnectorError> {
        let mut body = self.context.clone();
        let object = body.as_object_mut().expect("object");
        object.insert(String::from("statement"), json!(statement));
        object.insert(String::from("timeout"), json!(STATEMENT_TIMEOUT_SECONDS));
        object.insert(
            String::from("parameters"),
            json!({
                "binary_output_format": "HEX",
                "date_output_format": "YYYY-MM-DD",
                "time_output_format": "HH24:MI:SS",
                "timestamp_output_format": "YYYY-MM-DD HH24:MI:SS.FF9",
                "timestamp_ntz_output_format": "YYYY-MM-DD HH24:MI:SS.FF9",
                "timestamp_ltz_output_format": "YYYY-MM-DD HH24:MI:SS.FF9 TZHTZM",
                "timestamp_tz_output_format": "YYYY-MM-DD HH24:MI:SS.FF9 TZHTZM",
                "timezone": "UTC",
                "use_cached_result": "false",
            }),
        );
        if let Some(bindings) = bindings {
            object.insert(String::from("bindings"), bindings);
        }

        let response = self
            .client
            .post(&self.statements)
            .headers(self.headers.clone())
            .json(&body)
            .send()
            .await
            .map_err(|error| request_error(error, "Snowflake SQL API"))?;
        let status = response.status();
        let mut result = read_response(status, response).await?;

        let mut partitions = result.partitions;
        if result.handle.is_some() && partitions == 0 {
            // 202: the statement is still running.
            let handle = result.handle.clone().expect("handle");
            loop {
                tokio::time::sleep(POLL_INTERVAL).await;
                let response = self
                    .client
                    .get(format!("{}/{handle}", self.statements))
                    .headers(self.headers.clone())
                    .header(ACCEPT, "application/json")
                    .send()
                    .await
                    .map_err(|error| request_error(error, "Snowflake SQL API"))?;
                let status = response.status();
                result = read_response(status, response).await?;
                partitions = result.partitions;
                if result.handle.is_none() || partitions > 0 {
                    break;
                }
            }
        }

        let handle = result.handle.clone();
        for partition in 1..partitions {
            let Some(handle) = handle.as_deref() else {
                return Err(ConnectorError::new(
                    ErrorCode::UnsupportedFormat,
                    "Snowflake returned extra partitions without a statement handle",
                ));
            };
            let response = self
                .client
                .get(format!("{}/{handle}", self.statements))
                .headers(self.headers.clone())
                .header(ACCEPT, "application/json")
                .query(&[("partition", partition.to_string())])
                .send()
                .await
                .map_err(|error| request_error(error, "Snowflake SQL API"))?;
            let status = response.status();
            let page = read_response(status, response).await?;
            result.rows.extend(page.rows);
        }
        Ok(result)
    }
}

/// Builds the session state for one call.
fn session(endpoint: &str, credentials: &Credentials) -> Result<Session, ConnectorError> {
    let base = endpoint_base(endpoint)?;
    let client = Client::builder().build().map_err(|_| {
        ConnectorError::new(ErrorCode::Internal, "the HTTP client could not be created")
    })?;
    let mut headers = HeaderMap::new();
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", credentials.token.trim()))
        .map_err(|_| invalid("the Snowflake token contains invalid characters"))?;
    authorization.set_sensitive(true);
    headers.insert(AUTHORIZATION, authorization);
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static("ledger-connector-host/0.1"),
    );
    headers.insert(
        "x-snowflake-authorization-token-type",
        HeaderValue::from_static("PROGRAMMATIC_ACCESS_TOKEN"),
    );
    Ok(Session {
        client,
        statements: format!("{base}/api/v2/statements"),
        headers,
        context: credentials.context(),
    })
}

/// Validates the account URL and returns it without a trailing slash.
fn endpoint_base(endpoint: &str) -> Result<String, ConnectorError> {
    let url = Url::parse(endpoint.trim())
        .map_err(|_| invalid("the connection endpoint must be an absolute HTTP URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("the connection endpoint must use http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(
            "the connection endpoint must not embed credentials",
        ));
    }
    if url.fragment().is_some() {
        return Err(invalid(
            "the connection endpoint must not contain a fragment",
        ));
    }
    Ok(url.to_string().trim_end_matches('/').to_string())
}

/// One statement result, with partitions already downloaded.
struct ResultSet {
    rows: Vec<Vec<Value>>,
    /// Number of partitions announced by the first response.
    partitions: usize,
    /// Present while a statement is still running or has more partitions.
    handle: Option<String>,
}

/// Reads one SQL API response, polling state included, and classifies errors.
async fn read_response(
    status: StatusCode,
    response: reqwest::Response,
) -> Result<ResultSet, ConnectorError> {
    let body = response
        .json::<Value>()
        .await
        .map_err(|error| request_error(error, "Snowflake SQL API"))?;
    if status == StatusCode::ACCEPTED {
        let handle = body
            .get("statementHandle")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                ConnectorError::new(
                    ErrorCode::UnsupportedFormat,
                    "Snowflake accepted the statement without a handle",
                )
            })?;
        return Ok(ResultSet {
            rows: Vec::new(),
            partitions: 0,
            handle: Some(handle),
        });
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(ConnectorError::new(
            ErrorCode::Unauthorized,
            message(&body, "Snowflake rejected the access token"),
        ));
    }
    if status == StatusCode::REQUEST_TIMEOUT {
        return Err(ConnectorError::new(
            ErrorCode::Timeout,
            message(&body, "Snowflake cancelled the statement after its timeout"),
        ));
    }
    if status == StatusCode::NOT_FOUND {
        return Err(ConnectorError::new(
            ErrorCode::ResourceNotFound,
            message(&body, "the SQL API resource was not found"),
        ));
    }
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return Err(ConnectorError::new(
            ErrorCode::Unreachable,
            message(&body, "Snowflake is temporarily unavailable"),
        ));
    }
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        return Err(error_body(&body));
    }
    if !status.is_success() {
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            message(&body, "the Snowflake request was rejected"),
        ));
    }

    if body.get("code").and_then(Value::as_str) == Some(RESULT_TOO_LARGE) {
        return Err(ConnectorError::new(
            ErrorCode::TooLarge,
            "Snowflake reported a result set above its download limit",
        ));
    }
    let rows = match body.get("data") {
        Some(Value::Array(rows)) => rows
            .iter()
            .map(|row| row.as_array().cloned().unwrap_or_default())
            .collect(),
        Some(_) => {
            return Err(ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                "Snowflake returned a non-array `data` field",
            ));
        }
        None => Vec::new(),
    };
    Ok(ResultSet {
        partitions: body
            .get("resultSetMetaData")
            .and_then(|metadata| metadata.get("partitionInfo"))
            .and_then(Value::as_array)
            .map(|partitions| partitions.len())
            .unwrap_or(0),
        handle: body
            .get("statementHandle")
            .and_then(Value::as_str)
            .map(String::from),
        rows,
    })
}

/// Maps a 422 body onto the shared codes.
fn error_body(body: &Value) -> ConnectorError {
    let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
    let sql_state = body
        .get("sqlState")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mapped = if code == "002003" || sql_state == "42S02" || sql_state == "02000" {
        ErrorCode::ResourceNotFound
    } else {
        ErrorCode::InvalidRequest
    };
    ConnectorError::new(mapped, message(body, "Snowflake rejected the statement"))
}

fn message(body: &Value, fallback: &str) -> String {
    body.get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn request_error(error: reqwest::Error, target: &str) -> ConnectorError {
    let message = if error.is_timeout() {
        format!("{target} timed out")
    } else {
        format!("{target} request failed")
    };
    ConnectorError::new(ErrorCode::Unreachable, message)
}

/// Maps an INFORMATION_SCHEMA data type onto an ADR-015 logical type.
fn column_type(data_type: &str, precision: Option<u32>, scale: Option<i32>) -> Option<LogicalType> {
    Some(match data_type.to_ascii_uppercase().as_str() {
        "NUMBER" | "FIXED" | "DECIMAL" | "NUMERIC" => {
            let precision = precision?;
            let scale = scale.unwrap_or(0);
            if !(1..=38).contains(&precision) || scale < 0 {
                return None;
            }
            if scale == 0 && precision <= 18 {
                LogicalType::Int64
            } else {
                LogicalType::Decimal { precision, scale }
            }
        }
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "BYTEINT" => LogicalType::Int64,
        "REAL" | "FLOAT" | "FLOAT4" | "FLOAT8" | "DOUBLE" | "DOUBLE PRECISION" => {
            LogicalType::Double
        }
        "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "STRING" => LogicalType::String,
        "BOOLEAN" => LogicalType::Boolean,
        "DATE" => LogicalType::Date,
        "TIME" => LogicalType::String,
        "TIMESTAMP_NTZ" | "DATETIME" => LogicalType::TimestampWithoutTimezone,
        "TIMESTAMP" | "TIMESTAMP_LTZ" | "TIMESTAMP_TZ" => LogicalType::TimestampWithTimezone,
        "BINARY" | "VARBINARY" => LogicalType::Binary,
        "VARIANT" | "OBJECT" | "ARRAY" => LogicalType::String,
        _ => return None,
    })
}

/// Converts one API value into the logical type declared by discovery.
fn convert(value: &Value, column: &ColumnSchema) -> Result<Option<ScalarValue>, ConnectorError> {
    let Some(text) = text(value) else {
        return Ok(None);
    };
    let mismatch = || {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` is not a valid {}",
                column.name,
                label(&column.logical_type)
            ),
        )
    };
    Ok(Some(match column.logical_type {
        LogicalType::Boolean => match text.to_ascii_lowercase().as_str() {
            "true" => ScalarValue::Boolean(true),
            "false" => ScalarValue::Boolean(false),
            _ => return Err(mismatch()),
        },
        LogicalType::Int64 => match text.parse::<i64>() {
            Ok(value) => ScalarValue::Int64(value),
            Err(_) if is_integer_literal(&text) => {
                return Err(ConnectorError::new(
                    ErrorCode::TypeOutOfRange,
                    format!("column `{}` holds an integer above Int64", column.name),
                ));
            }
            Err(_) => return Err(mismatch()),
        },
        LogicalType::Double => text
            .parse::<f64>()
            .map(ScalarValue::Double)
            .map_err(|_| mismatch())?,
        LogicalType::Decimal { precision, scale } => decimal_from_text(&text, precision, scale)?,
        LogicalType::String => ScalarValue::String(text),
        LogicalType::Binary => ScalarValue::Binary(hex(&text).ok_or_else(mismatch)?),
        LogicalType::Date => {
            let value = NaiveDate::parse_from_str(&text, "%Y-%m-%d").map_err(|_| mismatch())?;
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
            ScalarValue::Date(
                i32::try_from(value.signed_duration_since(epoch).num_days()).map_err(|_| {
                    ConnectorError::new(ErrorCode::TypeOutOfRange, "date is out of range")
                })?,
            )
        }
        LogicalType::TimestampWithoutTimezone => {
            let value = NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| mismatch())?;
            ScalarValue::TimestampWithoutTimezone(value.and_utc().timestamp_micros())
        }
        LogicalType::TimestampWithTimezone => {
            let value = DateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f %z")
                .map_err(|_| mismatch())?;
            ScalarValue::TimestampWithTimezone(value.with_timezone(&Utc).timestamp_micros())
        }
    }))
}

/// Parses a fixed-point number into the declared precision and scale.
///
/// Pub(super) so the MCP adapter reuses the same decimal normalization for
/// structured JSON numbers (ADR-020 decision five: the MCP path consumes
/// JSON scalars directly, but the fixed-point rules are shared).
pub(super) fn decimal_from_text(
    text: &str,
    precision: u32,
    scale: i32,
) -> Result<ScalarValue, ConnectorError> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (integer, fraction) = match body.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (body, ""),
    };
    if integer.is_empty() && fraction.is_empty()
        || !integer.chars().all(|c| c.is_ascii_digit())
        || !fraction.chars().all(|c| c.is_ascii_digit())
    {
        return Err(ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!("`{text}` is not a decimal number"),
        ));
    }
    let scale = usize::try_from(scale).map_err(|_| {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            "negative decimal scales are unsupported",
        )
    })?;
    if fraction.len() > scale {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` has more fractional digits than the declared scale"),
        ));
    }
    let mut digits = if integer.is_empty() {
        String::from("0")
    } else {
        integer.to_string()
    };
    digits.push_str(fraction);
    digits.extend(std::iter::repeat_n('0', scale - fraction.len()));
    let unscaled: i128 = digits.parse().map_err(|_| {
        ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` does not fit the declared decimal"),
        )
    })?;
    let unscaled = if negative { -unscaled } else { unscaled };
    let magnitude = unscaled.unsigned_abs().to_string().len() as u32;
    if magnitude > precision {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` needs {magnitude} digits but the column declares {precision}"),
        ));
    }
    Ok(ScalarValue::Decimal {
        unscaled,
        scale: scale as i32,
    })
}

fn is_integer_literal(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

fn hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let mut chars = text.chars();
    while let (Some(high), Some(low)) = (chars.next(), chars.next()) {
        bytes.push(u8::from_str_radix(&format!("{high}{low}"), 16).ok()?);
    }
    Some(bytes)
}

/// Reads one API cell, allowing both string and scalar encodings.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::Array(_) | Value::Object(_) => Some(value.to_string()),
    }
}

fn cell(row: &[Value], index: usize) -> Result<&Value, ConnectorError> {
    row.get(index).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            "Snowflake returned a row shorter than its metadata",
        )
    })
}

fn number(value: &Value) -> Option<u32> {
    match value {
        Value::Number(number) => number.as_u64().and_then(|value| u32::try_from(value).ok()),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

fn signed(value: &Value) -> Option<i32> {
    match value {
        Value::Number(number) => number.as_i64().and_then(|value| i32::try_from(value).ok()),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

fn text_binding(value: &str) -> Value {
    json!({ "1": { "type": "TEXT", "value": value } })
}

fn split_resource(resource: &str) -> Result<(&str, &str, &str), ConnectorError> {
    let parts = resource.split('.').collect::<Vec<_>>();
    match parts.as_slice() {
        [database, schema, table]
            if !database.is_empty() && !schema.is_empty() && !table.is_empty() =>
        {
            Ok((database, schema, table))
        }
        _ => Err(invalid(format!(
            "resource `{resource}` must be `database.schema.table`"
        ))),
    }
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn label(logical: &LogicalType) -> &'static str {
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

fn require_read_only(connection: &Connection) -> Result<(), ConnectorError> {
    if connection.read_only {
        Ok(())
    } else {
        Err(invalid("Snowflake connections must be read-only"))
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn information_schema_types_follow_the_lenient_mapping() {
        assert_eq!(
            column_type("NUMBER", Some(18), Some(0)),
            Some(LogicalType::Int64)
        );
        assert_eq!(
            column_type("NUMBER", Some(38), Some(0)),
            Some(LogicalType::Decimal {
                precision: 38,
                scale: 0
            })
        );
        assert_eq!(
            column_type("NUMBER", Some(10), Some(2)),
            Some(LogicalType::Decimal {
                precision: 10,
                scale: 2
            })
        );
        assert_eq!(column_type("REAL", None, None), Some(LogicalType::Double));
        assert_eq!(
            column_type("TIMESTAMP_NTZ", None, Some(9)),
            Some(LogicalType::TimestampWithoutTimezone)
        );
        assert_eq!(
            column_type("TIMESTAMP_TZ", None, Some(9)),
            Some(LogicalType::TimestampWithTimezone)
        );
        assert_eq!(column_type("TIME", None, None), Some(LogicalType::String));
        assert_eq!(
            column_type("VARIANT", None, None),
            Some(LogicalType::String)
        );
        assert_eq!(column_type("BINARY", None, None), Some(LogicalType::Binary));
        assert_eq!(column_type("GEOGRAPHY", None, None), None);
        assert_eq!(column_type("VECTOR", None, None), None);
        assert_eq!(column_type("NUMBER", None, None), None);
    }

    #[test]
    fn decimals_are_scaled_and_checked_against_the_declaration() {
        assert!(matches!(
            decimal_from_text("12.34", 10, 2).expect("decimal"),
            ScalarValue::Decimal {
                unscaled: 1234,
                scale: 2
            }
        ));
        assert!(matches!(
            decimal_from_text("-0.5", 10, 2).expect("decimal"),
            ScalarValue::Decimal {
                unscaled: -50,
                scale: 2
            }
        ));
        assert!(matches!(
            decimal_from_text("7", 10, 0).expect("decimal"),
            ScalarValue::Decimal {
                unscaled: 7,
                scale: 0
            }
        ));
        assert!(decimal_from_text("1.234", 10, 2).is_err());
        assert!(decimal_from_text("12345678901", 10, 0).is_err());
        assert!(decimal_from_text("abc", 10, 2).is_err());
    }

    #[test]
    fn hex_and_scalar_text_are_parsed() {
        assert_eq!(hex("00ff"), Some(vec![0, 255]));
        assert_eq!(hex("0f0"), None);
        assert_eq!(hex("zz"), None);
        assert_eq!(text(&json!(true)), Some(String::from("true")));
        assert_eq!(text(&json!(null)), None);
        assert_eq!(text(&json!(12)), Some(String::from("12")));
    }

    #[test]
    fn resources_need_three_parts() {
        assert_eq!(
            split_resource("DB.SCHEMA.TABLE").expect("parts"),
            ("DB", "SCHEMA", "TABLE")
        );
        assert!(split_resource("SCHEMA.TABLE").is_err());
        assert!(split_resource("DB..TABLE").is_err());
    }
}
