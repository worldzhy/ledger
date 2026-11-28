//! Snowflake SQL API session, statement execution, and response classification.
//!
//! One connection is one schema: the [`Credentials`] carried in the auth
//! material pin `database` / `schema` / optional `warehouse` / `role`. The
//! [`Session`] wraps a reqwest client and posts to
//! `/api/v2/statements`, polling the async handle when Snowflake returns 202
//! and downloading every partition of the result.

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Value};

use ledger_connector_protocol::{ConnectorError, ErrorCode};

use crate::connector::ResolvedAuth;

/// Server-side statement timeout; the host deadline still cancels locally.
pub(crate) const STATEMENT_TIMEOUT_SECONDS: u64 = 300;
/// Delay between polls of an asynchronous statement.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Snowflake reports an oversized result with this code in an otherwise 200
/// response.
pub(crate) const RESULT_TOO_LARGE: &str = "391908";

/// Programmatic access token plus the session context of one connection.
#[derive(Deserialize)]
pub(crate) struct Credentials {
    pub(crate) token: String,
    pub(crate) database: String,
    pub(crate) schema: String,
    #[serde(default)]
    pub(crate) warehouse: Option<String>,
    #[serde(default)]
    pub(crate) role: Option<String>,
}

impl Credentials {
    pub(crate) fn parse(auth: &ResolvedAuth) -> Result<Self, ConnectorError> {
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

    pub(crate) fn context(&self) -> Value {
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
pub(crate) struct Session {
    client: Client,
    statements: String,
    headers: HeaderMap,
    context: Value,
}

impl Session {
    /// Executes one statement and returns every row of every partition.
    pub(crate) async fn execute(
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
pub(crate) fn session(
    endpoint: &str,
    credentials: &Credentials,
) -> Result<Session, ConnectorError> {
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
        HeaderValue::from_static("ledger-connector-runtime/0.1"),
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
pub(crate) struct ResultSet {
    pub(crate) rows: Vec<Vec<Value>>,
    /// Number of partitions announced by the first response.
    pub(crate) partitions: usize,
    /// Present while a statement is still running or has more partitions.
    pub(crate) handle: Option<String>,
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

pub(crate) fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}
