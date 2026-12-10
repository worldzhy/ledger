//! Container execution as a host-side tool. The Tauri layer injects a runner
//! backed by `ledger-engine`; the tool itself only shapes approval and results.

use std::fs;
use std::sync::Arc;

use async_trait::async_trait;
use ledger_error_codes::ErrorCode;
use ledger_types::{
    NetworkPolicy, OutputStream, ResourceLimits, RunObservation, RunRecord, RunRequest,
    ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{head, parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

const TAIL_CHARS: usize = 4000;

/// Host-side bridge to the container engine.
///
/// The request carries the workspace it targets; the runner must not infer a
/// different one from ambient state.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn execute(&self, request: RunRequest) -> Result<RunRecord, ToolError>;
}

pub struct ComputeRunTool {
    runner: Arc<dyn CommandRunner>,
    limits: ResourceLimits,
}

impl ComputeRunTool {
    pub fn new(runner: Arc<dyn CommandRunner>, limits: ResourceLimits) -> Self {
        Self { runner, limits }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInput {
    pub command: String,
    #[serde(default)]
    pub network: bool,
}

#[async_trait]
impl Tool for ComputeRunTool {
    fn name(&self) -> &'static str {
        "compute.run"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "compute.run",
                "description": "Run a shell command inside the workspace container. The workspace is mounted read-write and .ledger read-only. A computePath returned by another tool is an absolute container path; use it exactly as returned as a local input for this command, not as a project.read path. Network is off unless explicitly enabled for this run. Returns the exit code, changed artifacts, the verification verdict and bounded stdout/stderr tails.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "Shell command executed from the workspace root."
                        },
                        "network": {
                            "type": "boolean",
                            "description": "Enable network for this run only."
                        }
                    },
                    "required": ["command"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: RunInput = parse_args(args)?;
        if input.command.trim().is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "command must not be empty",
            )));
        }
        let network = if input.network {
            NetworkPolicy::Enabled
        } else {
            NetworkPolicy::Disabled
        };
        Ok(PreparedCall {
            tool: String::from("compute.run"),
            target: String::from("project"),
            category: ToolCategory::Execute,
            summary: format!(
                "在工作区容器内执行命令：{}",
                head(input.command.trim(), 120)
            ),
            impact: format!(
                "挂载工作区读写、.ledger 只读；{}；内存 {} MiB、{} 核、超时 {} 秒；不保留容器",
                network_label(network),
                self.limits.memory_bytes / (1024 * 1024),
                self.limits.cpu_count,
                self.limits.time_limit_seconds
            ),
            reversible: false,
            fields: vec![
                format!("命令：{}", head(input.command.trim(), 200)),
                format!("网络：{}", network_label(network)),
                format!(
                    "资源：{} MiB / {} 核 / {} 秒",
                    self.limits.memory_bytes / (1024 * 1024),
                    self.limits.cpu_count,
                    self.limits.time_limit_seconds
                ),
                String::from("挂载：工作区可写，.ledger 只读"),
            ],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: RunInput = parse_args(args)?;
        let request = RunRequest {
            project_dir: ctx.project_dir.to_string_lossy().to_string(),
            command: input.command.clone(),
            network: if input.network {
                NetworkPolicy::Enabled
            } else {
                NetworkPolicy::Disabled
            },
            limits: self.limits,
            task_id: None,
            run_id: None,
        };
        let record = self.runner.execute(request).await?;
        let stdout_tail = tail(&record.stdout);
        let stderr_tail = tail(&record.stderr);
        let truncated = record.stdout.inline.is_none() || record.stderr.inline.is_none();
        let succeeded = record.exit_code == Some(0) && !record.timed_out;
        let (error_code, error_message) = if succeeded {
            (None, None)
        } else if record.timed_out {
            (Some(ErrorCode::Timeout), Some(String::from("命令执行超时")))
        } else {
            (
                Some(ErrorCode::CommandFailed),
                Some(match record.exit_code {
                    Some(code) => format!("命令退出码 {code}"),
                    None => String::from("命令没有返回退出码"),
                }),
            )
        };

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: if succeeded {
                ToolStatus::Succeeded
            } else {
                ToolStatus::Failed
            },
            error_code,
            error_message,
            artifact_path: None,
            dataset: None,
            bytes_in: 0,
            bytes_out: record.stdout.bytes + record.stderr.bytes,
            content_hash: None,
            row_count: None,
            columns: Vec::new(),
            truncated,
            status_code: None,
            text: None,
            run: Some(RunObservation {
                run_id: record.id.clone(),
                exit_code: record.exit_code,
                timed_out: record.timed_out,
                duration_ms: record.duration_ms,
                artifacts: record.artifacts.clone(),
                verification_passed: record
                    .verification
                    .as_ref()
                    .filter(|result| result.applicable)
                    .map(|result| result.passed),
                verification_applicable: record
                    .verification
                    .as_ref()
                    .is_none_or(|result| result.applicable),
                stdout_path: record.stdout.path.clone(),
                stderr_path: record.stderr.path.clone(),
                stdout_tail,
                stderr_tail,
            }),
            duration_ms: record.duration_ms,
        })
    }
}

fn network_label(policy: NetworkPolicy) -> &'static str {
    match policy {
        NetworkPolicy::Enabled => "网络已开启",
        NetworkPolicy::Disabled => "网络关闭",
    }
}

fn tail(stream: &OutputStream) -> String {
    if let Some(inline) = &stream.inline {
        return take_tail(inline);
    }
    match fs::read(&stream.path) {
        Ok(bytes) => take_tail(&String::from_utf8_lossy(&bytes)),
        Err(_) => String::new(),
    }
}

fn take_tail(text: &str) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() <= TAIL_CHARS {
        return text.to_string();
    }
    chars[chars.len() - TAIL_CHARS..].iter().collect()
}
