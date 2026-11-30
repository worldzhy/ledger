use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use ledger_types::{
    is_private_endpoint, ChatMessage, ChatRole, ContextFileDetail, ModelEndpoint, ModelToolCall,
    TestOutcome, ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{head, parse_args, PreparedCall, Tool, ToolContext};
use crate::audit::{self, ContextManifest};
use crate::error::ToolError;
use crate::session;
use ledger_agent_context as context;
use ledger_workspace::config;
use ledger_workspace::store;

const INFER_MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ChatOutcome {
    pub content: String,
    pub tool_calls: Vec<ModelToolCall>,
}

/// One prepared chat request: the wire body and the exact number of bytes
/// that will leave the device.
pub struct ChatRequest {
    pub body: Value,
    pub bytes: u64,
}

/// Serializes the chat body once so callers can audit the real egress size
/// before sending, then send that same body.
pub fn chat_request(
    endpoint: &ModelEndpoint,
    system: &str,
    messages: &[ChatMessage],
    tools: Value,
) -> Result<ChatRequest, ToolError> {
    let mut wire = Vec::with_capacity(messages.len() + 1);
    wire.push(json!({ "role": "system", "content": system }));
    for message in messages {
        // The system prompt above is the only system message on the wire.
        // Session notices are interface history; strict providers reject
        // system messages that appear mid-conversation.
        if message.role == ChatRole::System {
            continue;
        }
        wire.push(to_wire(message));
    }

    let mut body = Map::new();
    body.insert("model".into(), Value::String(endpoint.model.clone()));
    body.insert("messages".into(), Value::Array(wire));
    body.insert("stream".into(), Value::Bool(true));
    body.insert("temperature".into(), json!(0));
    if tools
        .as_array()
        .map(|items| !items.is_empty())
        .unwrap_or(false)
    {
        body.insert("tools".into(), tools);
        body.insert("tool_choice".into(), Value::String(String::from("auto")));
    }

    let body = Value::Object(body);
    let bytes = serde_json::to_vec(&body)?.len() as u64;
    Ok(ChatRequest { body, bytes })
}

/// Streams one chat completion. `on_delta` receives text increments.
pub async fn chat_stream(
    http: &reqwest::Client,
    endpoint: &ModelEndpoint,
    api_key: &str,
    system: &str,
    messages: &[ChatMessage],
    tools: Value,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Result<ChatOutcome, ToolError> {
    let request = chat_request(endpoint, system, messages, tools)?;
    chat_stream_request(http, endpoint, api_key, request, on_delta).await
}

/// Sends an already built request. Callers that need to audit the egress size
/// should build it with [`chat_request`] first.
pub async fn chat_stream_request(
    http: &reqwest::Client,
    endpoint: &ModelEndpoint,
    api_key: &str,
    request: ChatRequest,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Result<ChatOutcome, ToolError> {
    let url = format!(
        "{}/chat/completions",
        endpoint.base_url.trim_end_matches('/')
    );

    let mut builder = http
        .post(&url)
        .timeout(Duration::from_secs(180))
        .json(&request.body);
    if !api_key.is_empty() {
        builder = builder.bearer_auth(api_key);
    }

    let response = builder.send().await.map_err(map_error)?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let message = format!("model endpoint returned {status}: {}", head(&text, 300));
        return Err(if status.as_u16() == 401 || status.as_u16() == 403 {
            ToolError::Unauthorized(message)
        } else {
            ToolError::Protocol(message)
        });
    }

    let mut assembler = StreamAssembler::default();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(map_error)?;
        for delta in assembler.push(&chunk)? {
            on_delta(&delta);
        }
    }
    Ok(assembler.finish())
}

pub async fn test(http: &reqwest::Client, endpoint: &ModelEndpoint, api_key: &str) -> TestOutcome {
    let mut ignore = |_: &str| {};
    match chat_stream(
        http,
        endpoint,
        api_key,
        "只回复 pong。",
        &[],
        json!([]),
        &mut ignore,
    )
    .await
    {
        Ok(outcome) => TestOutcome {
            ok: true,
            detail: format!("模型回复：{}", head(&outcome.content, 120)),
        },
        Err(error) => TestOutcome {
            ok: false,
            detail: error.to_string(),
        },
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInferInput {
    #[serde(default)]
    pub endpoint_id: Option<String>,
    pub input_path: String,
    pub instruction: String,
    #[serde(default)]
    pub output_schema: Option<String>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

impl ModelInferInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let endpoint = config::resolve_endpoint(&ctx.model_settings, self.endpoint_id.as_deref())?;
        ensure_private_endpoint(&endpoint)?;
        let max_bytes = self
            .max_bytes
            .unwrap_or(INFER_MAX_BYTES)
            .clamp(1024, 8 * INFER_MAX_BYTES);
        let (_, bytes) =
            context::read_explicit_file(&ctx.project_dir, &self.input_path, max_bytes)?;
        Ok(PreparedCall {
            tool: String::from("model.infer"),
            target: endpoint.id.clone(),
            category: ToolCategory::OutboundWrite,
            summary: format!("把文件原文发送给 {} 做一次性分析", endpoint.label),
            impact: format!(
                "会向 {} 发送文件原文（{bytes} 字节）及指令与包装提示；结果只写入会话产物，不会自动执行或写回业务系统",
                endpoint.base_url
            ),
            reversible: false,
            fields: vec![
                format!("端点：{}", endpoint.base_url),
                format!("传输：{}", super::transport_label(&endpoint.base_url)),
                format!("模型：{}", endpoint.model),
                format!("文件：{}（{bytes} 字节）", self.input_path),
                format!("指令：{}", head(&self.instruction, 160)),
            ],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
            deliver_plan: None,
            deliver_source: None,
            deliver_task_run_id: None,
        })
    }
}

/// ADR-008: raw data (L4) never leaves the machine for a public endpoint,
/// regardless of project switches. The explicit `model.infer` entry point is
/// the only L4 path.
fn ensure_private_endpoint(endpoint: &ModelEndpoint) -> Result<(), ToolError> {
    if is_private_endpoint(&endpoint.base_url) {
        Ok(())
    } else {
        Err(ToolError::Denied(format!(
            "raw data (L4) may only be sent to a local or private endpoint; `{}` is public",
            endpoint.base_url
        )))
    }
}

pub struct ModelInferTool;

/// Explicit-entry tool: the conversation model never receives this schema.
#[async_trait]
impl Tool for ModelInferTool {
    fn name(&self) -> &'static str {
        "model.infer"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "model.infer",
                "description": "Send one explicitly chosen workspace file to a model for a one-off analysis. Only reachable from the explicit user entry point.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "endpointId": {
                            "type": "string",
                            "description": "Configured endpoint identifier; defaults to the active one."
                        },
                        "inputPath": {
                            "type": "string",
                            "description": "Workspace-relative file whose contents are sent."
                        },
                        "instruction": { "type": "string" },
                        "outputSchema": { "type": "string" },
                        "maxBytes": { "type": "integer" }
                    },
                    "required": ["inputPath", "instruction"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        false
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ModelInferInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ModelInferInput = parse_args(args)?;
        execute_infer(&input, ctx, call_id).await
    }
}

pub async fn execute_infer(
    input: &ModelInferInput,
    ctx: &ToolContext,
    call_id: &str,
) -> Result<ToolResult, ToolError> {
    let endpoint = config::resolve_endpoint(&ctx.model_settings, input.endpoint_id.as_deref())?;
    ensure_private_endpoint(&endpoint)?;
    let api_key = if endpoint.credential_ref.is_empty() {
        String::new()
    } else {
        ctx.credentials.get(&endpoint.credential_ref)?
    };
    let max_bytes = input
        .max_bytes
        .unwrap_or(INFER_MAX_BYTES)
        .clamp(1024, 8 * INFER_MAX_BYTES);
    let (content, bytes_in) =
        context::read_explicit_file(&ctx.project_dir, &input.input_path, max_bytes)?;
    let sent = format!("{}\n{content}", input.instruction);
    let context_hash = store::sha256_hex(sent.as_bytes());
    let estimated_tokens = context::estimate_tokens(&sent);
    audit::append_context(
        &session::dir(&ctx.project_dir, &ctx.session_id)?,
        &ContextManifest {
            endpoint: endpoint.id.clone(),
            model: endpoint.model.clone(),
            layers: String::from("L0+L4（显式 model.infer）"),
            files: 1,
            bytes: bytes_in,
            hash: context_hash.clone(),
            rules_version: format!("{}+infer", context::RULES_VERSION),
            recorded_at: store::now(),
            session_id: ctx.session_id.clone(),
            run_id: None,
            details: vec![ContextFileDetail {
                path: input.input_path.clone(),
                layers: String::from("L4"),
                columns: 0,
                rows: 0,
                sampled_rows: 0,
                sampled_columns: Vec::new(),
                sensitive_columns: Vec::new(),
                estimated_tokens,
                document: None,
            }],
            estimated_tokens,
            token_budget: None,
            trimmed_files: 0,
            compressed_files: 0,
        },
    )?;

    let schema = input
        .output_schema
        .as_deref()
        .map(|schema| format!("\n\n期望输出结构：\n{schema}"))
        .unwrap_or_default();
    let prompt = format!(
        "{}\n\n文件 {}：\n```\n{}\n```{schema}",
        input.instruction.trim(),
        input.input_path,
        content
    );
    let message = session::new_message(ChatRole::User, prompt);
    let request = chat_request(
        &endpoint,
        "你是数据分析助手。只根据给定内容回答，不要编造。用中文。",
        &[message],
        json!([]),
    )?;
    // The audited egress is the serialized request: instruction, system
    // prompt and wrapping included, not just the input file.
    let bytes_out = request.bytes;
    let mut ignore = |_: &str| {};
    let outcome = chat_stream_request(&ctx.http, &endpoint, &api_key, request, &mut ignore).await?;

    let artifact = ctx.artifact_file(call_id, "inference.md")?;
    let header = format!(
        "<!-- ledger artifact\nsource: model.infer\nendpoint: {}\nmodel: {}\ninput: {}\ncontextHash: {context_hash}\ncreatedAt: {}\n-->\n\n",
        endpoint.base_url,
        endpoint.model,
        input.input_path,
        store::now()
    );
    std::fs::write(&artifact, format!("{header}{}", outcome.content))?;
    let artifact_hash = store::hash_file(&artifact)?;
    Ok(ToolResult {
        protocol: String::from(ledger_types::TOOL_PROTOCOL),
        status: ToolStatus::Succeeded,
        error_code: None,
        error_message: None,
        artifact_path: Some(ctx.relative(&artifact)),
        bytes_in,
        bytes_out,
        content_hash: Some(artifact_hash),
        row_count: None,
        columns: Vec::new(),
        truncated: false,
        status_code: None,
        text: None,
        run: None,
        duration_ms: 0,
    })
}

fn to_wire(message: &ChatMessage) -> Value {
    match message.role {
        ChatRole::System => json!({ "role": "system", "content": message.content }),
        ChatRole::User => json!({ "role": "user", "content": message.content }),
        ChatRole::Assistant => {
            let mut object = Map::new();
            object.insert("role".into(), Value::String(String::from("assistant")));
            object.insert(
                "content".into(),
                if message.content.is_empty() {
                    Value::Null
                } else {
                    Value::String(message.content.clone())
                },
            );
            if !message.tool_calls.is_empty() {
                let calls: Vec<Value> = message
                    .tool_calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": { "name": super::wire_tool_name(&call.tool), "arguments": call.arguments }
                        })
                    })
                    .collect();
                object.insert("tool_calls".into(), Value::Array(calls));
            }
            Value::Object(object)
        }
        ChatRole::Tool => json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
            "content": message.content
        }),
    }
}

#[derive(Default)]
struct StreamAssembler {
    buffer: Vec<u8>,
    content: String,
    calls: Vec<PartialCall>,
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

impl StreamAssembler {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>, ToolError> {
        self.buffer.extend_from_slice(chunk);
        let mut deltas = Vec::new();
        while let Some((index, length)) = find_event_end(&self.buffer) {
            let event: Vec<u8> = self.buffer.drain(..index + length).collect();
            self.handle_event(&event[..index], &mut deltas);
        }
        Ok(deltas)
    }

    fn handle_event(&mut self, event: &[u8], deltas: &mut Vec<String>) {
        let text = String::from_utf8_lossy(event);
        for line in text.lines() {
            let Some(payload) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim();
            if payload.is_empty() {
                continue;
            }
            if payload == "[DONE]" {
                break;
            }
            let chunk: StreamChunk = match serde_json::from_str(payload) {
                Ok(chunk) => chunk,
                Err(_) => continue,
            };
            for choice in chunk.choices {
                if let Some(content) = choice.delta.content {
                    if !content.is_empty() {
                        self.content.push_str(&content);
                        deltas.push(content);
                    }
                }
                if let Some(calls) = choice.delta.tool_calls {
                    for call in calls {
                        while self.calls.len() <= call.index {
                            self.calls.push(PartialCall::default());
                        }
                        let target = &mut self.calls[call.index];
                        if let Some(id) = call.id {
                            target.id.push_str(&id);
                        }
                        if let Some(function) = call.function {
                            if let Some(name) = function.name {
                                target.name.push_str(&name);
                            }
                            if let Some(arguments) = function.arguments {
                                target.arguments.push_str(&arguments);
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish(mut self) -> ChatOutcome {
        if !self.buffer.is_empty() {
            let event = std::mem::take(&mut self.buffer);
            let mut ignored = Vec::new();
            self.handle_event(&event, &mut ignored);
        }
        ChatOutcome {
            content: self.content,
            tool_calls: self
                .calls
                .into_iter()
                .filter(|call| !call.name.is_empty())
                .map(|call| ModelToolCall {
                    id: if call.id.is_empty() {
                        store::new_id()
                    } else {
                        call.id
                    },
                    tool: call.name,
                    arguments: call.arguments,
                })
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

fn find_event_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index + 1 < buffer.len() {
        if index + 3 < buffer.len() && &buffer[index..index + 4] == b"\r\n\r\n" {
            return Some((index, 4));
        }
        if &buffer[index..index + 2] == b"\n\n" {
            return Some((index, 2));
        }
        index += 1;
    }
    None
}

fn map_error(error: reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(String::from("model request timed out"))
    } else if error.is_connect() {
        ToolError::Unreachable(String::from("cannot connect to the model endpoint"))
    } else {
        ToolError::Protocol(head(&error.without_url().to_string(), 200))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_reports_the_serialized_egress_size() {
        let endpoint = ModelEndpoint {
            id: String::from("local"),
            label: String::from("Local"),
            base_url: String::from("https://example.com/v1"),
            model: String::from("demo"),
            credential_ref: String::new(),
        };
        let message = session::new_message(ChatRole::User, "分析销售数据");
        let request = chat_request(&endpoint, "系统提示", &[message], json!([])).expect("request");
        let expected = serde_json::to_vec(&request.body).expect("serialize").len() as u64;
        assert_eq!(request.bytes, expected);
        assert!(request.bytes > 10);
    }

    #[test]
    fn stream_assembler_accepts_crlf_and_trailing_event() {
        let mut assembler = StreamAssembler::default();
        let chunk = b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\r\n\r\n";
        let deltas = assembler.push(chunk).expect("push");
        assert_eq!(deltas, vec![String::from("ok")]);

        let trailing = b"data: {\"choices\":[{\"delta\":{\"content\":\"!\"}}]}";
        assembler.push(trailing).expect("push");
        let outcome = assembler.finish();
        assert_eq!(outcome.content, "ok!");
    }

    #[test]
    fn stream_assembler_merges_content_and_tool_calls() {
        let mut assembler = StreamAssembler::default();
        let first = br#"data: {"choices":[{"delta":{"content":"\u4f60\u597d"}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"db.query","arguments":"{\"connectionId\":"}}]}}]}

"#;
        let deltas = assembler.push(first).expect("push");
        assert_eq!(deltas, vec![String::from("你好")]);

        let second = br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"erp\",\"sql\":\"select 1\"}"}}]}}]}

data: [DONE]

"#;
        assembler.push(second).expect("push");
        let outcome = assembler.finish();
        assert_eq!(outcome.content, "你好");
        assert_eq!(outcome.tool_calls.len(), 1);
        assert_eq!(outcome.tool_calls[0].tool, "db.query");
        assert_eq!(outcome.tool_calls[0].id, "call_1");
        assert_eq!(
            outcome.tool_calls[0].arguments,
            "{\"connectionId\":\"erp\",\"sql\":\"select 1\"}"
        );
    }

    #[test]
    fn wire_format_keeps_tool_results_linked() {
        let mut message = session::new_message(ChatRole::Tool, "{\"ok\":true}");
        message.tool_call_id = Some(String::from("call_1"));
        let wire = to_wire(&message);
        assert_eq!(wire["role"], "tool");
        assert_eq!(wire["tool_call_id"], "call_1");
    }

    #[test]
    fn raw_data_is_refused_for_public_endpoints() {
        let mut endpoint = ModelEndpoint {
            id: String::from("public"),
            label: String::from("Public"),
            base_url: String::from("https://api.example.com/v1"),
            model: String::from("demo"),
            credential_ref: String::new(),
        };
        assert!(ensure_private_endpoint(&endpoint).is_err());

        endpoint.base_url = String::from("http://127.0.0.1:11434/v1");
        assert!(ensure_private_endpoint(&endpoint).is_ok());
    }

    #[test]
    fn session_notices_are_not_replayed_to_the_model() {
        let endpoint = ModelEndpoint {
            id: String::from("e"),
            label: String::from("E"),
            base_url: String::from("https://example.com"),
            model: String::from("m"),
            credential_ref: String::new(),
        };
        let messages = vec![
            session::new_message(ChatRole::User, "hi"),
            session::new_message(ChatRole::System, "用户拒绝了本次模型调用"),
        ];
        let request = chat_request(&endpoint, "sys", &messages, json!([])).expect("request");
        let roles: Vec<&str> = request.body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["role"].as_str().expect("role"))
            .collect();
        assert_eq!(roles, ["system", "user"]);
    }
}
