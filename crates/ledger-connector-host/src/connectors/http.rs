//! HTTP interface connector (ADR-011, ADR-015).
//!
//! One connection is one endpoint: the resource is the endpoint's origin-form
//! path and query. Responses are JSON arrays of objects, optionally reached
//! through `dataPath`, and every page is appended to the batch. Pagination is
//! next-token based; the token is carried across runs as the opaque cursor.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ledger_batch::{record_batch, BatchSink, Row};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, ConnectionKind, LogicalType, Resource,
    ResourceKind, ScalarValue, WriteMode,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ReadOutcome, ResolvedAuth,
};

/// A response body above this is rejected instead of buffered whole.
const MAX_PAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Page size sent when `limitParam` is configured without an explicit size.
const DEFAULT_PAGE_SIZE: u32 = 100;

/// HTTP JSON connector.
pub struct Http;

#[async_trait]
impl Connector for Http {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Http
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        require_read_only(connection)?;
        let credentials = Credentials::parse(auth)?;
        let location = Location::parse(&connection.endpoint)?;
        let client = client()?;

        // One sample page is enough to infer a schema and keeps discovery
        // cheap; later pages are validated against it during extraction.
        let page = fetch_page(&client, &location, &credentials, None).await?;
        if page.rows.is_empty() {
            return Err(ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!(
                    "GET {} returned no rows to infer a schema from",
                    location.path()
                ),
            ));
        }
        let schema = infer_columns(&page.rows)?;
        for key in &credentials.primary_key {
            if !schema.iter().any(|column| &column.name == key) {
                return Err(invalid(format!(
                    "primary key column `{key}` is missing from the response"
                )));
            }
        }

        let resources = vec![Resource {
            resource: location.resource.clone(),
            kind: ResourceKind::HttpResource,
            write_mode: WriteMode::Append,
            schema: Some(schema),
            primary_key: credentials.primary_key.clone(),
        }];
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
        require_read_only(request.connection)?;
        if request.schema.is_empty() {
            return Err(invalid("the extraction schema has no columns"));
        }
        let credentials = Credentials::parse(auth)?;
        let location = Location::parse(&request.connection.endpoint)?;
        location.require_resource(request.resource)?;
        let client = client()?;

        let mut token = cursor_token(request.cursor)?;
        let mut seen = BTreeSet::new();
        if let Some(token) = token.as_ref() {
            seen.insert(token.clone());
        }

        loop {
            let Page { rows, next } =
                fetch_page(&client, &location, &credentials, token.as_deref()).await?;
            let rows = convert_rows(&rows, request.schema)?;
            if !rows.is_empty() {
                let batch = record_batch(request.schema, &rows).map_err(batch_failure)?;
                sink.write(&batch).map_err(batch_failure)?;
            }
            let Some(next) = next else {
                break;
            };
            if !seen.insert(next.clone()) {
                // A repeated token would read the same page forever; fail
                // instead of letting a broken endpoint spin.
                return Err(invalid(
                    "the endpoint returned a pagination cursor it already produced",
                ));
            }
            token = Some(next);
        }

        // The token that produced the last page is the persisted position:
        // replaying that page on the next run is the overlap the watermark
        // model permits (implementation spec §6).
        Ok(ReadOutcome {
            cursor_after: token.map(|token| json!({ "token": token })),
        })
    }

    async fn query(
        &self,
        _request: &QueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "HTTP resources do not support SQL queries",
        ))
    }
}

/// One decoded page.
struct Page {
    rows: Vec<Map<String, Value>>,
    next: Option<String>,
}

/// Credentials, response shape and pagination of one HTTP connection.
///
/// The control plane resolves this JSON per call; nothing here is persisted by
/// the host.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credentials {
    /// Sent as `Authorization: Bearer …`.
    #[serde(default)]
    bearer: Option<String>,
    /// Basic authentication; `password` may be empty.
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    /// Extra request headers, e.g. an API key.
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// Dot path to the row array inside the response; absent means top level.
    #[serde(default)]
    data_path: Option<String>,
    #[serde(default)]
    pagination: Pagination,
    /// Declared primary key; empty means keyless (ADR-013).
    #[serde(default)]
    primary_key: Vec<String>,
}

impl Credentials {
    fn parse(auth: &ResolvedAuth) -> Result<Self, ConnectorError> {
        let material = auth.material.trim();
        if material.is_empty() || material == "null" {
            return Ok(Self::default());
        }
        serde_json::from_str(material).map_err(|_| {
            ConnectorError::new(
                ErrorCode::Unauthorized,
                "HTTP credentials must be a JSON object",
            )
        })
    }

    /// Applies authentication and fixed headers without echoing their values.
    fn apply(
        &self,
        mut request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, ConnectorError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(USER_AGENT, HeaderValue::from_static("ledger/0.1"));

        let bearer = self
            .bearer
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let username = self
            .username
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if bearer.is_some() && username.is_some() {
            return Err(invalid(
                "HTTP credentials must not combine bearer and basic authentication",
            ));
        }

        for (name, value) in &self.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| invalid("an HTTP credential header name is invalid"))?;
            if name == AUTHORIZATION && (bearer.is_some() || username.is_some()) {
                return Err(invalid(
                    "HTTP credentials declare the Authorization header twice",
                ));
            }
            let value = HeaderValue::from_str(value)
                .map_err(|_| invalid("an HTTP credential header value is invalid"))?;
            headers.insert(name, value);
        }

        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        } else if let Some(username) = username {
            request = request.basic_auth(username, self.password.as_deref());
        }
        Ok(request.headers(headers))
    }

    fn token_param(&self) -> &str {
        self.pagination
            .token_param
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("cursor")
    }

    fn token_path(&self) -> Option<&str> {
        self.pagination
            .token_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    fn page_limit(&self) -> Result<Option<(&str, u32)>, ConnectorError> {
        let Some(name) = self
            .pagination
            .limit_param
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Ok(None);
        };
        let size = self.pagination.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if size == 0 {
            return Err(invalid("pagination.pageSize must be positive"));
        }
        Ok(Some((name, size)))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    /// Request query parameter carrying the cursor; default `cursor`.
    #[serde(default)]
    token_param: Option<String>,
    /// Response field holding the next cursor; default `next`, then `nextCursor`.
    #[serde(default)]
    token_path: Option<String>,
    /// Request query parameter carrying the page size, when the endpoint needs one.
    #[serde(default)]
    limit_param: Option<String>,
    #[serde(default)]
    page_size: Option<u32>,
}

/// Endpoint of one connection and the resource name it publishes.
struct Location {
    url: Url,
    resource: String,
}

impl Location {
    fn parse(endpoint: &str) -> Result<Self, ConnectorError> {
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
        let resource = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        };
        Ok(Self { url, resource })
    }

    fn path(&self) -> &str {
        self.url.path()
    }

    fn require_resource(&self, resource: &str) -> Result<(), ConnectorError> {
        if resource == self.resource {
            Ok(())
        } else {
            Err(ConnectorError::new(
                ErrorCode::ResourceNotFound,
                "the requested resource is not served by this connection",
            ))
        }
    }
}

fn client() -> Result<Client, ConnectorError> {
    Client::builder().build().map_err(|_| {
        ConnectorError::new(ErrorCode::Internal, "the HTTP client could not be created")
    })
}

/// Fetches one page, replacing the pagination parameters of the endpoint query.
async fn fetch_page(
    client: &Client,
    location: &Location,
    credentials: &Credentials,
    token: Option<&str>,
) -> Result<Page, ConnectorError> {
    let limit = credentials.page_limit()?;
    let url = with_params(&location.url, credentials.token_param(), token, limit);

    let request = credentials.apply(client.get(url))?;
    let mut response = request
        .send()
        .await
        .map_err(|error| request_error(error, location.path()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(status, location.path()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PAGE_BYTES)
    {
        return Err(too_large(location.path()));
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| request_error(error, location.path()))?
    {
        if body.len().saturating_add(chunk.len()) as u64 > MAX_PAGE_BYTES {
            return Err(too_large(location.path()));
        }
        body.extend_from_slice(&chunk);
    }

    let mut root: Value = serde_json::from_slice(&body).map_err(|error| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!("GET {} did not return JSON: {error}", location.path()),
        )
    })?;
    let next = next_token(&root, credentials.token_path())?;
    let rows = take_rows(&mut root, credentials.data_path.as_deref(), location.path())?;
    Ok(Page { rows, next })
}

/// Rebuilds the query with the host-owned pagination parameters replaced.
fn with_params(
    url: &Url,
    token_param: &str,
    token: Option<&str>,
    limit: Option<(&str, u32)>,
) -> Url {
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut next = url.clone();
    {
        let mut pairs = next.query_pairs_mut();
        pairs.clear();
        for (key, value) in existing {
            let replaced = key == token_param || limit.is_some_and(|(name, _)| name == key);
            if !replaced {
                pairs.append_pair(&key, &value);
            }
        }
        if let Some(token) = token {
            pairs.append_pair(token_param, token);
        }
        if let Some((name, size)) = limit {
            pairs.append_pair(name, &size.to_string());
        }
    }
    next
}

/// Reads the next cursor; a missing, null or empty value ends the read.
fn next_token(root: &Value, configured: Option<&str>) -> Result<Option<String>, ConnectorError> {
    let value = match configured {
        Some(path) => at_path(root, path),
        None => at_path(root, "next").or_else(|| at_path(root, "nextCursor")),
    };
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(token)) if token.is_empty() => Ok(None),
        Some(Value::String(token)) => Ok(Some(token.clone())),
        // Numeric cursors are common and are carried as their decimal text.
        Some(Value::Number(token)) => Ok(Some(token.to_string())),
        Some(_) => Err(ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            "the pagination cursor is neither a string nor a number",
        )),
    }
}

/// Moves the row array out of the response.
fn take_rows(
    root: &mut Value,
    data_path: Option<&str>,
    path: &str,
) -> Result<Vec<Map<String, Value>>, ConnectorError> {
    let node = match data_path {
        Some(data_path) => at_path_mut(root, data_path),
        None => Some(root),
    };
    let Some(node) = node else {
        return Err(ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!(
                "GET {path} has no rows at `{}`",
                data_path.unwrap_or_default()
            ),
        ));
    };
    let node = std::mem::replace(node, Value::Null);
    let Value::Array(items) = node else {
        return Err(ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!("GET {path} did not return a JSON array of objects"),
        ));
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(row) => Ok(row),
            _ => Err(ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!("GET {path} returned an array element that is not an object"),
            )),
        })
        .collect()
}

fn at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

fn at_path_mut<'a>(value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut current = value;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        current = current.as_object_mut()?.get_mut(segment)?;
    }
    Some(current)
}

/// Infers a canonical schema from the sampled rows.
///
/// Only types a JSON value proves are used: booleans, integers, doubles and
/// strings. Numbers widen from integer to double; any other mix, or a nested
/// value, is rejected instead of coerced. Every column is nullable because a
/// single sample cannot prove absence is impossible.
fn infer_columns(rows: &[Map<String, Value>]) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let names: BTreeSet<&String> = rows.iter().flat_map(|row| row.keys()).collect();
    let mut columns = Vec::with_capacity(names.len());
    for name in names {
        let mut observed: Option<Observed> = None;
        for row in rows {
            let Some(value) = row.get(name) else {
                continue;
            };
            let value = match value {
                Value::Null => continue,
                Value::Bool(_) => Observed::Boolean,
                Value::Number(number) => {
                    if number.as_i64().is_some() {
                        Observed::Integer
                    } else if number.as_u64().is_some() {
                        return Err(ConnectorError::new(
                            ErrorCode::TypeOutOfRange,
                            format!("column `{name}` holds an integer beyond int64"),
                        ));
                    } else {
                        Observed::Double
                    }
                }
                Value::String(_) => Observed::String,
                Value::Array(_) | Value::Object(_) => {
                    return Err(ConnectorError::new(
                        ErrorCode::UnsupportedType,
                        format!("column `{name}` holds nested JSON"),
                    ));
                }
            };
            observed = Some(match (observed, value) {
                (None, value) => value,
                (Some(Observed::Integer), Observed::Double)
                | (Some(Observed::Double), Observed::Integer) => Observed::Double,
                (Some(previous), value) if previous == value => previous,
                _ => {
                    return Err(ConnectorError::new(
                        ErrorCode::UnsupportedType,
                        format!("column `{name}` mixes JSON types"),
                    ));
                }
            });
        }
        let logical_type = match observed {
            // A column that is null in every sampled row has no evidence of a
            // type; string is the least surprising stable choice.
            None | Some(Observed::String) => LogicalType::String,
            Some(Observed::Boolean) => LogicalType::Boolean,
            Some(Observed::Integer) => LogicalType::Int64,
            Some(Observed::Double) => LogicalType::Double,
        };
        columns.push(ColumnSchema {
            name: name.clone(),
            logical_type,
            nullable: true,
        });
    }
    Ok(columns)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Observed {
    Boolean,
    Integer,
    Double,
    String,
}

/// Converts one page into canonical rows, keeping the declared schema.
fn convert_rows(
    rows: &[Map<String, Value>],
    schema: &[ColumnSchema],
) -> Result<Vec<Row>, ConnectorError> {
    rows.iter()
        .map(|row| {
            schema
                .iter()
                .map(|column| convert_value(row.get(&column.name), column))
                .collect()
        })
        .collect()
}

fn convert_value(
    value: Option<&Value>,
    column: &ColumnSchema,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let value = match &column.logical_type {
        LogicalType::Boolean => {
            ScalarValue::Boolean(value.as_bool().ok_or_else(|| type_mismatch(&column.name))?)
        }
        LogicalType::Int64 => {
            ScalarValue::Int64(value.as_i64().ok_or_else(|| type_mismatch(&column.name))?)
        }
        LogicalType::Double => {
            ScalarValue::Double(value.as_f64().ok_or_else(|| type_mismatch(&column.name))?)
        }
        LogicalType::String => ScalarValue::String(
            value
                .as_str()
                .ok_or_else(|| type_mismatch(&column.name))?
                .to_string(),
        ),
        other => {
            return Err(ConnectorError::new(
                ErrorCode::TypeMismatch,
                format!(
                    "HTTP extraction cannot produce `{}` values for column `{}`",
                    other.label(),
                    column.name
                ),
            ));
        }
    };
    Ok(Some(value))
}

fn type_mismatch(column: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::TypeMismatch,
        format!("column `{column}` does not match the value returned by the endpoint"),
    )
}

fn cursor_token(cursor: Option<&Value>) -> Result<Option<String>, ConnectorError> {
    match cursor {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => match map.get("token") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(token)) if token.is_empty() => Ok(None),
            Some(Value::String(token)) => Ok(Some(token.clone())),
            Some(_) => Err(invalid("the HTTP cursor must hold a string `token`")),
        },
        Some(_) => Err(invalid("the HTTP cursor must be an object")),
    }
}

fn require_read_only(connection: &Connection) -> Result<(), ConnectorError> {
    if connection.read_only {
        Ok(())
    } else {
        Err(invalid("only read-only connections are supported"))
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

fn too_large(path: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::TooLarge,
        format!("GET {path} returned more than {MAX_PAGE_BYTES} bytes"),
    )
}

/// Maps a transport failure without echoing the URL, its query or the headers.
fn request_error(error: reqwest::Error, path: &str) -> ConnectorError {
    let (code, detail) = if error.is_timeout() {
        (ErrorCode::Timeout, "timed out")
    } else if error.is_connect() {
        (ErrorCode::Unreachable, "could not reach the endpoint")
    } else if error.is_body() {
        (ErrorCode::Unreachable, "response body could not be read")
    } else {
        (ErrorCode::Unreachable, "request failed")
    };
    ConnectorError::new(code, format!("GET {path} {detail}"))
}

fn status_error(status: StatusCode, path: &str) -> ConnectorError {
    let code = match status.as_u16() {
        401 | 403 => ErrorCode::Unauthorized,
        404 | 410 => ErrorCode::ResourceNotFound,
        408 => ErrorCode::Timeout,
        // Throttling and server failures are transient.
        429 | 500..=599 => ErrorCode::Unreachable,
        _ => ErrorCode::InvalidRequest,
    };
    ConnectorError::new(code, format!("GET {path} failed with HTTP {status}"))
}
