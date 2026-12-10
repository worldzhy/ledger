use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use ledger_types::{ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::{head, parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use ledger_workspace::store;

const DEFAULT_MAX_BYTES: u64 = 32 * 1024 * 1024;
const HARD_MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_REQUEST_BODY: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchInput {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_path: Option<String>,
    #[serde(default)]
    pub output_name: Option<String>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

impl FetchInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let url = parse_url(&self.url)?;
        let method = self.method.trim().to_ascii_uppercase();
        validate_method(&method)?;
        let origin = origin_of(&url);
        let category = if method == "GET" || method == "HEAD" {
            ToolCategory::InboundRead
        } else {
            ToolCategory::OutboundDataTransfer
        };

        let mut body_bytes = 0u64;
        if let Some(path) = &self.body_path {
            let resolved = store::resolve_within(&ctx.project_dir, path)?;
            let metadata = std::fs::metadata(&resolved)?;
            if !metadata.is_file() {
                return Err(ToolError::InvalidRequest(String::from(
                    "request body is not a file",
                )));
            }
            if metadata.len() > MAX_REQUEST_BODY {
                return Err(ToolError::TooLarge(format!(
                    "request body exceeds {MAX_REQUEST_BODY} bytes"
                )));
            }
            body_bytes = metadata.len();
        }

        let max_bytes = self
            .max_bytes
            .unwrap_or(DEFAULT_MAX_BYTES)
            .clamp(1024, HARD_MAX_BYTES);
        let path = url.path();
        let mut display = format!("{origin}{path}");
        if url.query().is_some() {
            display.push_str("?…");
        }

        let mut fields = vec![
            format!("目标：{origin}"),
            format!("方法：{method}"),
            format!("传输：{}", super::transport_label(url.scheme())),
            format!("响应上限：{max_bytes} 字节"),
        ];
        if let Some(name) = &self.output_name {
            fields.push(format!("保存为：{}", validate_output_name(name)?));
        }
        if !self.headers.is_empty() {
            let names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
            fields.push(format!("请求头：{}", names.join(", ")));
        }
        if body_bytes > 0 {
            fields.push(format!("请求体：{body_bytes} 字节"));
        }

        if let Some(path) = &self.body_path {
            fields.push(format!("请求体文件：{path}"));
        }

        Ok(PreparedCall {
            tool: String::from("http.fetch"),
            target: origin.clone(),
            category,
            summary: format!("向 {display} 发送 {method} 请求"),
            impact: match (&self.body_path, category) {
                (Some(path), ToolCategory::OutboundDataTransfer) => format!(
                    "会把文件 {path}（{body_bytes} 字节）发送到外部系统，响应最多保存 {max_bytes} 字节"
                ),
                (_, ToolCategory::OutboundDataTransfer) => format!(
                    "会把 {body_bytes} 字节请求体发送到外部系统，响应最多保存 {max_bytes} 字节"
                ),
                _ => format!("只读取外部数据，响应最多保存 {max_bytes} 字节"),
            },
            reversible: method == "GET" || method == "HEAD",
            fields,
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
        })
    }
}

pub struct HttpFetchTool;

#[async_trait]
impl Tool for HttpFetchTool {
    fn name(&self) -> &'static str {
        "http.fetch"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "http.fetch",
                "description": "Send an HTTP request from the host and save the response body as a session artifact. Returns status code, byte counts and computePath for local compute.run processing only. The response body is not returned inline and computePath must not be passed to project.read.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "method": {
                            "type": "string",
                            "enum": ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"]
                        },
                        "url": { "type": "string" },
                        "headers": {
                            "type": "object",
                            "additionalProperties": { "type": "string" }
                        },
                        "bodyPath": {
                            "type": "string",
                            "description": "Workspace-relative file sent as the request body."
                        },
                        "maxBytes": { "type": "integer" },
                        "outputName": {
                            "type": "string",
                            "description": "Flat file name for the saved response inside this call's session artifact directory. Paths, separators and parent segments are rejected."
                        }
                    },
                    "required": ["method", "url"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: FetchInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: FetchInput = parse_args(args)?;
        execute(&input, ctx, call_id).await
    }
}

pub async fn execute(
    input: &FetchInput,
    ctx: &ToolContext,
    call_id: &str,
) -> Result<ToolResult, ToolError> {
    let url = parse_url(&input.url)?;
    let method = input.method.trim().to_ascii_uppercase();
    validate_method(&method)?;

    let body = match &input.body_path {
        Some(path) => {
            let resolved = store::resolve_within(&ctx.project_dir, path)?;
            let metadata = std::fs::metadata(&resolved)?;
            if metadata.len() > MAX_REQUEST_BODY {
                return Err(ToolError::TooLarge(format!(
                    "request body exceeds {MAX_REQUEST_BODY} bytes"
                )));
            }
            std::fs::read(&resolved)?
        }
        None => Vec::new(),
    };
    let bytes_in = body.len() as u64;

    let method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|_| ToolError::InvalidRequest(format!("invalid method `{method}`")))?;
    let mut request = ctx
        .http
        .request(method, url.clone())
        .timeout(Duration::from_secs(60));
    for (name, value) in &input.headers {
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| ToolError::InvalidRequest(format!("invalid header `{name}`")))?;
        let header_value = reqwest::header::HeaderValue::from_str(value)
            .map_err(|_| ToolError::InvalidRequest(format!("invalid value for header `{name}`")))?;
        request = request.header(header_name, header_value);
    }
    if !input
        .headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("user-agent"))
    {
        request = request.header(reqwest::header::USER_AGENT, "ledger/0.1");
    }
    if !body.is_empty() {
        request = request.body(body);
    }

    let response = request.send().await.map_err(map_request_error)?;
    let status = response.status();

    let max_bytes = input
        .max_bytes
        .unwrap_or(DEFAULT_MAX_BYTES)
        .clamp(1024, HARD_MAX_BYTES);
    let artifact = ctx.artifact_file(
        call_id,
        &match &input.output_name {
            Some(name) => validate_output_name(name)?,
            None => artifact_name(&url),
        },
    )?;
    let mut file = std::fs::File::create(&artifact)?;
    let mut written = 0u64;
    let mut truncated = false;

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(map_request_error)?;
        let remaining = max_bytes.saturating_sub(written);
        if chunk.len() as u64 > remaining {
            if remaining > 0 {
                file.write_all(&chunk[..remaining as usize])?;
                written += remaining;
            }
            truncated = true;
            break;
        }
        file.write_all(&chunk)?;
        written += chunk.len() as u64;
    }
    file.flush()?;
    drop(file);

    let content_hash = store::hash_file(&artifact)?;
    Ok(ToolResult {
        protocol: String::from(ledger_types::TOOL_PROTOCOL),
        status: ToolStatus::Succeeded,
        error_code: None,
        error_message: None,
        artifact_path: Some(ctx.relative(&artifact)),
        dataset: None,
        bytes_in,
        bytes_out: written,
        content_hash: Some(content_hash),
        row_count: None,
        columns: Vec::new(),
        truncated,
        status_code: Some(status.as_u16()),
        text: None,
        run: None,
        duration_ms: 0,
    })
}

fn parse_url(raw: &str) -> Result<Url, ToolError> {
    let url = Url::parse(raw)
        .map_err(|error| ToolError::InvalidRequest(format!("invalid URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::InvalidRequest(String::from(
            "only http and https URLs are supported",
        )));
    }
    if url.host_str().is_none() {
        return Err(ToolError::InvalidRequest(String::from("URL has no host")));
    }
    Ok(url)
}

fn validate_method(method: &str) -> Result<(), ToolError> {
    if matches!(method, "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE") {
        Ok(())
    } else {
        Err(ToolError::InvalidRequest(format!(
            "method `{method}` is not supported"
        )))
    }
}

fn origin_of(url: &Url) -> String {
    match url.port() {
        Some(port) => format!("{}://{}:{port}", url.scheme(), url.host_str().unwrap_or("")),
        None => format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")),
    }
}

fn artifact_name(url: &Url) -> String {
    let raw = std::path::Path::new(url.path())
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let name: String = raw
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_')
        })
        .take(80)
        .collect();
    if name.is_empty() || name == "." || name == ".." {
        String::from("response.bin")
    } else {
        name
    }
}

fn map_request_error(error: reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(String::from("request timed out"))
    } else if error.is_connect() {
        ToolError::Unreachable(String::from("cannot connect to the target"))
    } else {
        ToolError::Unreachable(head(&error.without_url().to_string(), 200))
    }
}

fn validate_output_name(name: &str) -> Result<String, ToolError> {
    let name = name.trim();
    let valid = !name.is_empty()
        && name.len() <= 80
        && name != "."
        && name != ".."
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_')
        });
    if valid {
        Ok(name.to_string())
    } else {
        Err(ToolError::InvalidRequest(format!(
            "invalid output name `{name}`"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_and_https_are_allowed() {
        assert!(parse_url("https://example.com/a").is_ok());
        assert!(parse_url("http://127.0.0.1:8080").is_ok());
        assert!(parse_url("file:///etc/passwd").is_err());
        assert!(parse_url("not a url").is_err());
    }

    #[test]
    fn origins_drop_paths_and_queries() {
        let url = parse_url("https://api.example.com/v1/items?token=secret").expect("url");
        assert_eq!(origin_of(&url), "https://api.example.com");
        assert_eq!(artifact_name(&url), "items");
    }

    #[test]
    fn output_names_stay_flat() {
        assert!(validate_output_name("data.csv").is_ok());
        assert!(validate_output_name("../data.csv").is_err());
        assert!(validate_output_name("a/b").is_err());
        assert!(validate_output_name("..").is_err());
    }

    #[test]
    fn methods_are_limited() {
        assert!(validate_method("GET").is_ok());
        assert!(validate_method("TRACE").is_err());
    }

    #[test]
    fn schema_describes_the_protected_artifact_channel() {
        let schema = HttpFetchTool.schema();
        let description = schema["function"]["description"]
            .as_str()
            .expect("description");
        assert!(description.contains("computePath"));
        assert!(description.contains("compute.run"));
        assert!(description.contains("must not be passed to project.read"));
    }

    /// Guards NRM-04b: every `FetchInput` field must be declared in the
    /// published schema (ADR-007 documents `outputName` as a capability).
    #[test]
    fn schema_declares_every_decoded_field() {
        let schema = HttpFetchTool.schema();
        let properties = schema["function"]["parameters"]["properties"]
            .as_object()
            .expect("properties object");
        for field in [
            "method",
            "url",
            "headers",
            "bodyPath",
            "outputName",
            "maxBytes",
        ] {
            assert!(properties.contains_key(field), "schema omits `{field}`");
        }
    }
}
