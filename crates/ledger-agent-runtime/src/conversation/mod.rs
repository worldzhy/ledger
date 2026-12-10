//! Conversation orchestration: the model loop, approval gating and per-session
//! serialization. External capabilities come from `ledger-agent-tools`.

mod grants;
mod history;
mod prompt;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use ledger_types::{
    AgentEvent, ApprovalAction, ApprovalDecision, ApprovalRequest, AuthorizationSource,
    ChatMessage, ChatRole, Locale, ProjectPolicy, ToolCallRecord, ToolCategory, ToolResult,
    ToolStatus,
};

use ledger_agent_context as context;
use ledger_agent_tools::audit::{self, ContextManifest};
use ledger_agent_tools::error::ToolError;
use ledger_agent_tools::session;
use ledger_agent_tools::tools::{self, PreparedCall, Registry, ToolContext};
use ledger_settings::config;
use ledger_settings::credentials::{self, CredentialStore};
use ledger_settings::policy;
use ledger_workspace::store;

use ledger_types::policy::{is_connection_granted, is_granted};

use grants::{connection_key, permanent_grant};
use history::repair_dangling_tool_calls;
use prompt::{system_prompt, TaskPromptContext};

/// Asks the user for a decision. The implementation is responsible for
/// showing the card (Tauri emits an event; tests record it).
#[async_trait]
pub trait ApprovalGate: Send + Sync {
    async fn decide(
        &self,
        session_id: &str,
        request: &ApprovalRequest,
    ) -> Result<ApprovalDecision, ToolError>;
}

/// Pushes incremental updates to the interface.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: AgentEvent);
}

pub struct AgentRuntime {
    pub project_dir: PathBuf,
    /// Application-level files shared across projects and sessions.
    pub global_root: PathBuf,
    /// Application-level model settings, shared across projects and sessions.
    pub model_path: PathBuf,
    pub credentials: Arc<dyn CredentialStore>,
    pub approval: Arc<dyn ApprovalGate>,
    pub events: Arc<dyn EventSink>,
    pub http: reqwest::Client,
    pub registry: Arc<Registry>,
    pub locks: TurnLocks,
    pub max_steps: usize,
    /// Effective interface/model locale (ADR-017 decision four).
    pub locale: Locale,
}

/// Serializes turns per session so one transcript is never written by two
/// concurrent runs.
#[derive(Clone, Default)]
pub struct TurnLocks {
    inner: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl TurnLocks {
    pub async fn acquire(&self, session_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .entry(session_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    /// Whether any session is currently running a turn.
    pub fn any_active(&self) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.values().any(|lock| lock.try_lock().is_err())
    }
}

struct Authorized {
    decision: Option<ApprovalDecision>,
    source: AuthorizationSource,
    permanent_grant: Option<ledger_db::PermanentGrant>,
}

fn is_task_bypass_tool(name: &str) -> bool {
    matches!(name, "dataset.transform" | "compute.run")
}

fn conversation_chat_tools(registry: &Registry, task_linked: bool) -> serde_json::Value {
    let mut schemas = registry.chat_tools();
    if task_linked {
        let dataset_transform = tools::wire_tool_name("dataset.transform");
        let compute_run = tools::wire_tool_name("compute.run");
        if let Some(items) = schemas.as_array_mut() {
            items.retain(|schema| {
                let name = schema
                    .pointer("/function/name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                name != dataset_transform && name != compute_run
            });
        }
    }
    schemas
}

fn reject_task_bypass(
    call: &ledger_types::ModelToolCall,
    session_id: &str,
    locale: Locale,
) -> (ToolResult, ToolCallRecord) {
    let started_at = store::now();
    let message = match locale {
        Locale::Chinese => format!(
            "任务会话禁止调用 {}；请把输入和转换脚本写入候选 DAG，并调用 task.update_dag 保存",
            call.tool
        ),
        Locale::English => format!(
            "{} is forbidden in a task session; put the inputs and transformation script into the candidate DAG and save it with task.update_dag",
            call.tool
        ),
    };
    let result = ToolResult::failed(
        ledger_agent_tools::error::ErrorCode::InvalidRequest,
        message,
        0,
    );
    let record = ToolCallRecord::start(
        &call.id,
        &call.tool,
        "",
        ToolCategory::LocalWrite,
        session_id,
        &started_at,
    )
    .request(
        format!("任务会话拒绝绕过 DAG 调用 {}", call.tool),
        store::sha256_hex(call.arguments.as_bytes()),
    )
    .settle(&result, store::now());
    (result, record)
}

impl AgentRuntime {
    pub async fn send_turn(
        &self,
        session_id: &str,
        user_text: &str,
        skills: &[ledger_types::PromptCapability],
    ) -> Result<ledger_types::ConversationSession, ToolError> {
        let project_dir = self.project_dir.as_path();
        let _turn = self.locks.acquire(session_id).await;
        let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
        let mut session = ledger_db::get_conversation_session(&pool, session_id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| {
                ToolError::InvalidRequest(format!("session `{session_id}` not found"))
            })?;
        // An interrupted turn (app restart, closed approval) can leave the
        // trailing assistant message without all of its tool responses.
        let repairs = repair_dangling_tool_calls(&mut session);
        ledger_db::append_conversation_messages(&pool, session_id, &repairs)
            .await
            .map_err(db_error)?;

        let is_first_user_message = !session
            .messages
            .iter()
            .any(|message| message.role == ChatRole::User);
        let user_message = session::new_message(ChatRole::User, user_text);
        let title = is_first_user_message.then(|| session::make_title(user_text));
        ledger_db::append_conversation_message(&pool, session_id, &user_message, title.as_deref())
            .await
            .map_err(db_error)?;
        if let Some(title) = title {
            session.title = title;
        }
        session::append(&mut session, user_message.clone());
        self.events
            .emit(AgentEvent::message(session_id, &user_message));

        let settings = config::load_model_file(&self.model_path)?;
        let endpoint = config::resolve_endpoint(&settings, None)?;
        let api_key = if endpoint.credential_ref.is_empty() {
            String::new()
        } else {
            self.credentials.get(&endpoint.credential_ref)?
        };

        let chat_policy = policy::load(project_dir)?;
        let bundle = context::build(
            project_dir,
            &chat_policy.context.samples,
            chat_policy
                .context
                .samples
                .allowed_endpoints
                .iter()
                .any(|id| id == &endpoint.id),
            chat_policy.context.token_budget,
        )?;
        let tool_context = ToolContext::load(
            project_dir,
            &self.global_root,
            &self.model_path,
            session_id,
            self.credentials.clone(),
            self.http.clone(),
        )?;
        // Surface imported files and locally-committed datasets so the model
        // knows which DatasetRef inputs `dataset.transform` can target.
        let (imported_files, extraction_batches, transforms, diff_runs) = tokio::join!(
            {
                let pd = project_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    ledger_workspace::store::list_imported_files(&pd).unwrap_or_default()
                })
            },
            ledger_workspace::extraction::list_extractions(project_dir, None, None, 50),
            {
                let pd = project_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    ledger_workspace::transform::list(&pd).unwrap_or_default()
                })
            },
            {
                let pd = project_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    ledger_parquet_catalog::list_diffs(&pd, 50).unwrap_or_default()
                })
            },
        );
        let imported_files = imported_files.unwrap_or_default();
        let extraction_batches = extraction_batches.unwrap_or_default();
        let transforms = transforms.unwrap_or_default();
        let diff_runs = diff_runs.unwrap_or_default();
        let skill_context = skills
            .iter()
            .map(|skill| format!("### {}\n{}", skill.name, skill.content))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut context_text = bundle.text.clone();
        if !skills.is_empty() {
            let skill_header = match self.locale {
                Locale::Chinese => "\n\n## 用户显式加载的技能\n以下技能仅提供方法与领域规则，不扩展任何工具权限。\n\n",
                Locale::English => "\n\n## Explicitly loaded skills\nThese skills only provide methods and domain rules; they do not extend any tool permissions.\n\n",
            };
            context_text.push_str(skill_header);
            context_text.push_str(&skill_context);
        }
        let task_prompt = tool_context
            .current_task
            .as_ref()
            .map(|task| TaskPromptContext {
                description: task.description.clone(),
                description_revision: task.description_revision,
                dag_description_revision: task.dag_description_revision,
                dag_json: task.dag.as_ref().map(ToString::to_string),
                dag_hash: ledger_db::dag_hash(task.dag.as_ref()),
                status: task.status.clone(),
            });
        let system = system_prompt(
            &context_text,
            task_prompt.as_ref(),
            &tool_context.connections,
            &imported_files,
            &extraction_batches,
            &transforms,
            &diff_runs,
            self.locale,
        );
        let (impact, summary, field_labels, trimmed_extra, loaded_skills, denied_notice) =
            match self.locale {
                Locale::Chinese => {
                    let sample_text = if bundle.sampled_rows > 0 {
                        format!("，以及 {} 行白名单列样本", bundle.sampled_rows)
                    } else {
                        String::new()
                    };
                    let impact = format!(
                    "本次发送 {} 个文件的元数据{sample_text}，共 {} 字节（约 {} tokens）；不包含完整文件内容，系统提示与历史消息另计",
                    bundle.details.len(),
                    bundle.bytes,
                    bundle.estimated_tokens
                );
                    (
                        impact,
                        format!("向 {} 发送会话与工作区元数据", endpoint.label),
                        (
                            String::from("端点"),
                            String::from("传输"),
                            String::from("模型"),
                            String::from("上下文"),
                            String::from("文件数"),
                            String::from("样本行数"),
                            String::from("估算 token"),
                            String::from("上下文哈希"),
                        ),
                        String::from("；另有 {} 个文件因上下文预算未列出"),
                        String::from("；加载 {} 个技能"),
                        String::from("用户拒绝了本次模型调用，没有发送任何内容。"),
                    )
                }
                Locale::English => {
                    let sample_text = if bundle.sampled_rows > 0 {
                        format!(
                            ", plus {} sampled whitelisted-column rows",
                            bundle.sampled_rows
                        )
                    } else {
                        String::new()
                    };
                    let impact = format!(
                    "Sending metadata for {} files{sample_text}: {} bytes (~{} tokens); full file contents are not included; system prompt and history are counted separately",
                    bundle.details.len(),
                    bundle.bytes,
                    bundle.estimated_tokens
                );
                    (
                        impact,
                        format!(
                            "Sending session and workspace metadata to {}",
                            endpoint.label
                        ),
                        (
                            String::from("Endpoint"),
                            String::from("Transport"),
                            String::from("Model"),
                            String::from("Context"),
                            String::from("File count"),
                            String::from("Sampled rows"),
                            String::from("Estimated tokens"),
                            String::from("Context hash"),
                        ),
                        String::from("; {} more files omitted due to context budget"),
                        String::from("; {} skills loaded"),
                        String::from("User denied this model call; nothing was sent."),
                    )
                }
            };
        let mut impact = impact;
        if bundle.trimmed_files > 0 {
            impact.push_str(&trimmed_extra.replace("{}", &bundle.trimmed_files.to_string()));
        }
        if let Some(note) = &bundle.sample_note {
            impact.push('；');
            impact.push_str(note);
        }
        if !skills.is_empty() {
            impact.push_str(&loaded_skills.replace("{}", &skills.len().to_string()));
        }
        let request_hash = if skills.is_empty() {
            bundle.hash.clone()
        } else {
            store::sha256_hex(format!("{}\n{skill_context}", bundle.hash).as_bytes())
        };
        let mut chat_prepared = PreparedCall {
            tool: String::from("model.chat"),
            target: credentials::destination_key(&endpoint.id, "", &endpoint.base_url),
            category: ToolCategory::OutboundDataTransfer,
            summary,
            impact,
            reversible: true,
            fields: vec![
                format!("{}：{}", field_labels.0, endpoint.base_url),
                format!(
                    "{}：{}",
                    field_labels.1,
                    tools::transport_label(&endpoint.base_url)
                ),
                format!("{}：{}", field_labels.2, endpoint.model),
                format!("{}：{}", field_labels.3, bundle.layers),
                format!("{}：{}", field_labels.4, bundle.details.len()),
                format!("{}：{}", field_labels.5, bundle.sampled_rows),
                format!("{}：{}", field_labels.6, bundle.estimated_tokens),
                format!(
                    "{}：{}",
                    field_labels.7,
                    &bundle.hash[..12.min(bundle.hash.len())]
                ),
            ],
            permanent_allowed: true,
            request_hash,
            policy: None,
        };
        if !skills.is_empty() {
            let (skill_field, join_sep) = match self.locale {
                Locale::Chinese => (String::from("技能"), "、"),
                Locale::English => (String::from("Skills"), ", "),
            };
            chat_prepared.fields.push(format!(
                "{}：{}",
                skill_field,
                skills
                    .iter()
                    .map(|skill| skill.name.as_str())
                    .collect::<Vec<_>>()
                    .join(join_sep)
            ));
        }

        let chat_call_id = store::new_id();
        let chat_started_at = store::now();
        let authorized = self
            .authorize(session_id, &chat_policy, &chat_prepared)
            .await?;

        if authorized.source == AuthorizationSource::Denied {
            let notice = session::new_message(ChatRole::System, denied_notice);
            self.audit_model_chat(
                &pool,
                session_id,
                &chat_call_id,
                &chat_prepared,
                &authorized,
                ToolStatus::Denied,
                0,
                0,
                &chat_started_at,
                Some(&notice),
            )
            .await?;
            session::append(&mut session, notice.clone());
            self.events.emit(AgentEvent::message(session_id, &notice));
            self.events.emit(AgentEvent::turn_finished(session_id));
            return Ok(session);
        }

        let mut steps = 0usize;
        loop {
            if steps >= self.max_steps {
                let message = format!("已达到本轮 {} 步上限，未继续调用工具。", self.max_steps);
                self.events.emit(AgentEvent::failed(session_id, &message));
                return Err(ToolError::Protocol(message));
            }
            steps += 1;

            let assistant_id = store::new_id();
            self.events
                .emit(AgentEvent::turn_started(session_id, &assistant_id));

            let call_id = store::new_id();
            let started_at = store::now();
            let started = Instant::now();

            audit::append_context(
                project_dir,
                &ContextManifest {
                    endpoint: endpoint.id.clone(),
                    model: endpoint.model.clone(),
                    layers: bundle.layers.clone(),
                    files: bundle.file_count as u64,
                    bytes: bundle.bytes,
                    hash: bundle.hash.clone(),
                    rules_version: String::from(context::RULES_VERSION),
                    recorded_at: started_at.clone(),
                    session_id: session_id.to_string(),
                    run_id: None,
                    details: bundle.details.clone(),
                    estimated_tokens: bundle.estimated_tokens,
                    token_budget: bundle.token_budget,
                    trimmed_files: bundle.trimmed_files,
                    compressed_files: bundle.compressed_files,
                },
            )
            .await?;

            let mut on_delta = |text: &str| {
                self.events
                    .emit(AgentEvent::delta(session_id, &assistant_id, text));
            };
            let chat_request = tools::model::chat_request(
                &endpoint,
                &system,
                &session.messages,
                conversation_chat_tools(&self.registry, tool_context.current_task.is_some()),
            )?;
            // Audited egress: the serialized body that is actually sent,
            // including the system prompt, history and tool schemas.
            let request_bytes = chat_request.bytes;
            let outcome = tools::model::chat_stream_request(
                &self.http,
                &endpoint,
                &api_key,
                chat_request,
                &mut on_delta,
            )
            .await;

            let duration_ms = started.elapsed().as_millis() as u64;
            let outcome = match outcome {
                Ok(outcome) => {
                    self.audit_model_chat(
                        &pool,
                        session_id,
                        &call_id,
                        &chat_prepared,
                        &authorized,
                        ToolStatus::Succeeded,
                        request_bytes,
                        duration_ms,
                        &started_at,
                        None,
                    )
                    .await?;
                    outcome
                }
                Err(error) => {
                    let notice =
                        session::new_message(ChatRole::System, format!("模型调用失败：{error}"));
                    self.audit_model_chat(
                        &pool,
                        session_id,
                        &call_id,
                        &chat_prepared,
                        &authorized,
                        ToolStatus::Failed,
                        request_bytes,
                        duration_ms,
                        &started_at,
                        Some(&notice),
                    )
                    .await?;
                    session::append(&mut session, notice.clone());
                    self.events.emit(AgentEvent::message(session_id, &notice));
                    self.events
                        .emit(AgentEvent::failed(session_id, error.to_string()));
                    return Err(error);
                }
            };

            // Model APIs return wire-safe names; restore the dotted internal
            // names before planning, auditing and storing the call.
            let mut outcome = outcome;
            for call in &mut outcome.tool_calls {
                if let Some(internal) = self.registry.resolve_wire(&call.tool) {
                    let internal = internal.to_string();
                    call.tool = internal;
                }
            }

            let mut assistant = session::new_message(ChatRole::Assistant, outcome.content.clone());
            assistant.id = assistant_id.clone();
            assistant.tool_calls = outcome.tool_calls.clone();
            ledger_db::append_conversation_message(&pool, session_id, &assistant, None)
                .await
                .map_err(db_error)?;
            session::append(&mut session, assistant.clone());
            self.events
                .emit(AgentEvent::message(session_id, &assistant));

            if outcome.tool_calls.is_empty() {
                self.events.emit(AgentEvent::turn_finished(session_id));
                return Ok(session);
            }

            for call in &outcome.tool_calls {
                let tool_policy = policy::load(project_dir)?;
                let (result, record, permanent_grant) = self
                    .run_tool_call(session_id, &tool_policy, &tool_context, call)
                    .await?;
                let message = tool_message(call, result);
                if let Some(record) = &record {
                    ledger_db::append_conversation_message_with_tool_call(
                        &pool,
                        session_id,
                        &message,
                        record,
                        permanent_grant.as_ref(),
                    )
                    .await
                    .map_err(db_error)?;
                } else {
                    ledger_db::append_conversation_message(&pool, session_id, &message, None)
                        .await
                        .map_err(db_error)?;
                }
                session::append(&mut session, message.clone());
                self.events.emit(AgentEvent::message(session_id, &message));
                if let Some(record) = record {
                    self.events
                        .emit(AgentEvent::tool_finished(session_id, &record));
                }
            }
        }
    }

    /// Runs one explicit, user-initiated tool call outside the model loop.
    ///
    /// Explicit calls always ask for approval, never consult or write project
    /// grants, and share the audit and transcript paths with in-loop calls.
    pub async fn run_explicit_tool(
        &self,
        session_id: &str,
        tool: &str,
        arguments: &str,
    ) -> Result<ledger_types::ConversationSession, ToolError> {
        let project_dir = self.project_dir.as_path();
        let _turn = self.locks.acquire(session_id).await;
        let pool = ledger_db::open(project_dir).await.map_err(db_error)?;
        let mut session = ledger_db::get_conversation_session(&pool, session_id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| {
                ToolError::InvalidRequest(format!("session `{session_id}` not found"))
            })?;
        let tool_context = ToolContext::load(
            project_dir,
            &self.global_root,
            &self.model_path,
            session_id,
            self.credentials.clone(),
            self.http.clone(),
        )?;
        let plan = self.registry.plan(tool, arguments, &tool_context)?;
        let prepared = plan.prepared().clone();
        let call_id = store::new_id();
        let started_at = store::now();

        let request = ApprovalRequest {
            id: call_id.clone(),
            tool: prepared.tool.clone(),
            target: prepared.target.clone(),
            category: prepared.category,
            summary: prepared.summary.clone(),
            impact: prepared.impact.clone(),
            reversible: prepared.reversible,
            fields: prepared.fields.clone(),
            permanent_allowed: false,
        };
        let decision = self.approval.decide(session_id, &request).await?;

        if !decision.is_allowed() {
            let rejected = ToolResult::denied("用户拒绝了本次工具调用", 0);
            let record = ToolCallRecord::start(
                &call_id,
                &prepared.tool,
                &prepared.target,
                prepared.category,
                session_id,
                &started_at,
            )
            .request(&prepared.summary, &prepared.request_hash)
            .authorized(Some(decision.clone()), Some(AuthorizationSource::Denied))
            .settle(&rejected, store::now());
            let notice = session::new_message(
                ChatRole::System,
                "用户拒绝了本次工具调用，没有发送任何内容。",
            );
            ledger_db::append_conversation_message_with_tool_call(
                &pool, session_id, &notice, &record, None,
            )
            .await
            .map_err(db_error)?;
            session::append(&mut session, notice.clone());
            self.events.emit(AgentEvent::message(session_id, &notice));
            self.events
                .emit(AgentEvent::tool_finished(session_id, &record));
            return Ok(session);
        }

        let result = plan.execute(&tool_context, &call_id).await;
        let record = ToolCallRecord::start(
            &call_id,
            &prepared.tool,
            &prepared.target,
            prepared.category,
            session_id,
            &started_at,
        )
        .request(&prepared.summary, &prepared.request_hash)
        .authorized(Some(decision.clone()), Some(decision.source()))
        .settle(&result, store::now());

        let content = match result.status {
            ToolStatus::Succeeded => format!(
                "{} 完成：{}",
                prepared.tool,
                result.artifact_path.clone().unwrap_or_default()
            ),
            _ => format!(
                "{} 失败：{}",
                prepared.tool,
                result
                    .error_message
                    .clone()
                    .unwrap_or_else(|| String::from("unknown error"))
            ),
        };
        let mut message = session::new_message(ChatRole::Assistant, content);
        message.tool_name = Some(prepared.tool.clone());
        message.tool_result = Some(result);
        ledger_db::append_conversation_message_with_tool_call(
            &pool, session_id, &message, &record, None,
        )
        .await
        .map_err(db_error)?;
        session::append(&mut session, message.clone());
        self.events.emit(AgentEvent::message(session_id, &message));
        self.events
            .emit(AgentEvent::tool_finished(session_id, &record));
        Ok(session)
    }

    async fn run_tool_call(
        &self,
        session_id: &str,
        project_policy: &ProjectPolicy,
        tool_context: &ToolContext,
        call: &ledger_types::ModelToolCall,
    ) -> Result<
        (
            ToolResult,
            Option<ToolCallRecord>,
            Option<ledger_db::PermanentGrant>,
        ),
        ToolError,
    > {
        if self
            .registry
            .get(&call.tool)
            .is_some_and(|tool| !tool.chat_exposed())
        {
            let started_at = store::now();
            let result = ToolResult::denied(
                format!("{} 不在会话循环内可用；请让用户通过显式入口发起", call.tool),
                0,
            );
            // `model.infer` is the only chat-hidden tool and it plans as an
            // outbound data transfer, so no plan exists to read the category from.
            let record = ToolCallRecord::start(
                &call.id,
                &call.tool,
                "",
                ToolCategory::OutboundDataTransfer,
                session_id,
                &started_at,
            )
            .request(
                format!("模型请求在会话内调用 {}", call.tool),
                store::sha256_hex(call.arguments.as_bytes()),
            )
            .authorized(None, Some(AuthorizationSource::Denied))
            .settle(&result, store::now());
            return Ok((result, Some(record), None));
        }

        if tool_context.current_task.is_some() && is_task_bypass_tool(&call.tool) {
            let (result, record) = reject_task_bypass(call, session_id, self.locale);
            return Ok((result, Some(record), None));
        }

        let started_at = store::now();
        let started = Instant::now();
        let plan = match self
            .registry
            .plan(&call.tool, &call.arguments, tool_context)
        {
            Ok(plan) => plan,
            Err(error) => {
                let result = ToolResult::failed(
                    error.error_code(),
                    error.to_string(),
                    started.elapsed().as_millis() as u64,
                );
                let record = ToolCallRecord::start(
                    &call.id,
                    &call.tool,
                    "",
                    ToolCategory::InboundRead,
                    session_id,
                    &started_at,
                )
                .request(
                    format!("无法解析 {} 的参数", call.tool),
                    store::sha256_hex(call.arguments.as_bytes()),
                )
                .settle(&result, store::now());
                return Ok((result, Some(record), None));
            }
        };

        let prepared = plan.prepared().clone();
        let authorized = if plan.approval_required() {
            self.authorize(session_id, project_policy, &prepared)
                .await?
        } else {
            Authorized {
                decision: None,
                source: AuthorizationSource::Automatic,
                permanent_grant: None,
            }
        };

        if authorized.source == AuthorizationSource::Denied {
            let duration_ms = started.elapsed().as_millis() as u64;
            let result = ToolResult::denied("用户拒绝了本次工具调用", duration_ms);
            let record = ToolCallRecord::start(
                &call.id,
                &prepared.tool,
                &prepared.target,
                prepared.category,
                session_id,
                &started_at,
            )
            .request(&prepared.summary, &prepared.request_hash)
            .authorized(
                authorized.decision.clone(),
                Some(AuthorizationSource::Denied),
            )
            .settle(&result, store::now());
            return Ok((result, Some(record), None));
        }

        let result = plan.execute(tool_context, &call.id).await;
        let record = ToolCallRecord::start(
            &call.id,
            &prepared.tool,
            &prepared.target,
            prepared.category,
            session_id,
            &started_at,
        )
        .request(&prepared.summary, &prepared.request_hash)
        .authorized(authorized.decision.clone(), Some(authorized.source))
        .settle(&result, store::now());
        Ok((result, Some(record), authorized.permanent_grant))
    }

    async fn authorize(
        &self,
        session_id: &str,
        policy: &ProjectPolicy,
        prepared: &PreparedCall,
    ) -> Result<Authorized, ToolError> {
        let connection_key = connection_key(prepared);
        let granted = match &connection_key {
            Some(key) => is_connection_granted(policy, key),
            None => is_granted(policy, &prepared.tool, &prepared.target, prepared.category),
        };
        if granted {
            return Ok(Authorized {
                decision: None,
                source: AuthorizationSource::ProjectPolicy,
                permanent_grant: None,
            });
        }

        let request = ApprovalRequest {
            id: store::new_id(),
            tool: prepared.tool.clone(),
            target: prepared.target.clone(),
            category: prepared.category,
            summary: prepared.summary.clone(),
            impact: prepared.impact.clone(),
            reversible: prepared.reversible,
            fields: prepared.fields.clone(),
            permanent_allowed: prepared.permanent_allowed,
        };
        let decision = self.approval.decide(session_id, &request).await?;
        if !decision.is_allowed() {
            return Ok(Authorized {
                decision: Some(decision),
                source: AuthorizationSource::Denied,
                permanent_grant: None,
            });
        }

        let pending_grant =
            if decision.action == ApprovalAction::AllowProject && prepared.permanent_allowed {
                Some(permanent_grant(prepared, connection_key.as_ref()))
            } else {
                None
            };

        let source =
            if decision.action == ApprovalAction::AllowProject && !prepared.permanent_allowed {
                AuthorizationSource::RunOnce
            } else {
                decision.source()
            };
        Ok(Authorized {
            decision: Some(decision),
            source,
            permanent_grant: pending_grant,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn audit_model_chat(
        &self,
        pool: &sqlx::SqlitePool,
        session_id: &str,
        call_id: &str,
        prepared: &PreparedCall,
        authorized: &Authorized,
        status: ToolStatus,
        bytes_out: u64,
        duration_ms: u64,
        started_at: &str,
        message: Option<&ChatMessage>,
    ) -> Result<(), ToolError> {
        let record = ToolCallRecord::start(
            call_id,
            &prepared.tool,
            &prepared.target,
            prepared.category,
            session_id,
            started_at,
        )
        .request(&prepared.summary, &prepared.request_hash)
        .authorized(authorized.decision.clone(), Some(authorized.source))
        .closed(status, bytes_out, duration_ms, store::now());
        if let Some(message) = message {
            ledger_db::append_conversation_message_with_tool_call(
                pool,
                session_id,
                message,
                &record,
                authorized.permanent_grant.as_ref(),
            )
            .await
            .map_err(db_error)
        } else {
            let mut transaction = pool.begin().await.map_err(|error| db_error(error.into()))?;
            ledger_db::insert_tool_call_in_transaction(&mut transaction, &record)
                .await
                .map_err(db_error)?;
            if let Some(grant) = authorized.permanent_grant.as_ref() {
                ledger_db::insert_permanent_grant_in_transaction(&mut transaction, grant)
                    .await
                    .map_err(db_error)?;
            }
            transaction
                .commit()
                .await
                .map_err(|error| db_error(error.into()))
        }
    }
}

fn db_error(error: ledger_db::DbError) -> ToolError {
    ToolError::Database(error.to_string())
}

/// Projects the persisted UI/audit result into the model-facing contract
/// (ADR-046). Protected artifacts remain available to local container code,
/// but are never advertised as Generated paths accepted by `project.read`.
fn model_projection(tool: &str, result: &ToolResult) -> serde_json::Value {
    let mut value = serde_json::to_value(result)
        .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    if tool != "project.write" {
        object.remove("artifactPath");
    }
    if let Some(path) = result
        .artifact_path
        .as_deref()
        .filter(|path| path.starts_with(".ledger/"))
    {
        object.insert(
            String::from("computePath"),
            format!("/workspace/{path}").into(),
        );
    }
    value
}

fn tool_message(call: &ledger_types::ModelToolCall, result: ToolResult) -> ChatMessage {
    let content = serde_json::to_string(&model_projection(call.tool.as_str(), &result))
        .unwrap_or_else(|_| String::from("{}"));
    ChatMessage {
        id: store::new_id(),
        role: ChatRole::Tool,
        created_at: store::now(),
        content,
        tool_calls: Vec::new(),
        tool_call_id: Some(call.id.clone()),
        tool_name: Some(call.tool.clone()),
        tool_result: Some(result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{DatasetRef, ModelEndpoint};
    use serde_json::{json, Value};

    fn call(tool: &str) -> ledger_types::ModelToolCall {
        ledger_types::ModelToolCall {
            id: String::from("call-1"),
            tool: String::from(tool),
            arguments: String::from("{}"),
        }
    }

    struct UnusedCommandRunner;

    #[async_trait::async_trait]
    impl ledger_agent_tools::tools::compute::CommandRunner for UnusedCommandRunner {
        async fn execute(
            &self,
            _request: ledger_types::RunRequest,
        ) -> Result<ledger_types::RunRecord, ledger_agent_tools::error::ToolError> {
            unreachable!("schema inspection never executes compute.run")
        }
    }

    fn artifact_result(path: &str) -> ToolResult {
        ToolResult {
            status: ToolStatus::Succeeded,
            artifact_path: Some(String::from(path)),
            ..ToolResult::failed(
                ledger_agent_tools::error::ErrorCode::Internal,
                "not used",
                0,
            )
        }
    }

    #[test]
    fn task_sessions_hide_direct_conversion_tools_without_changing_other_sessions() {
        let registry = Registry::with_runner(
            std::sync::Arc::new(UnusedCommandRunner),
            ledger_types::ResourceLimits::default(),
        );
        let names = |schemas: Value| {
            schemas
                .as_array()
                .expect("tool schema array")
                .iter()
                .filter_map(|schema| schema.pointer("/function/name"))
                .filter_map(Value::as_str)
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let ordinary = names(conversation_chat_tools(&registry, false));
        assert!(ordinary.contains(&String::from("dataset_transform")));
        assert!(ordinary.contains(&String::from("compute_run")));

        for _ in 0..2 {
            let task = names(conversation_chat_tools(&registry, true));
            assert!(!task.contains(&String::from("dataset_transform")));
            assert!(!task.contains(&String::from("compute_run")));
            assert!(task.contains(&String::from("script_write")));
        }
    }

    #[test]
    fn task_bypass_rejection_is_a_failed_tool_result_without_approval() {
        for locale in [Locale::Chinese, Locale::English] {
            for tool in ["dataset.transform", "compute.run"] {
                let (result, record) = reject_task_bypass(&call(tool), "session-1", locale);
                assert_eq!(result.status, ToolStatus::Failed);
                assert_eq!(
                    result.error_code,
                    Some(ledger_agent_tools::error::ErrorCode::InvalidRequest)
                );
                assert!(result.error_message.as_deref().is_some_and(|message| {
                    message.contains("task.update_dag") && message.contains(tool)
                }));
                assert!(record.approval.is_none());
                assert!(record.authorization.is_none());
            }
        }
    }

    #[test]
    fn protected_artifacts_are_compute_inputs_not_generated_read_paths() {
        for tool in ["connection.preview", "http.fetch", "connection.call"] {
            let path = ".ledger/sessions/s/artifacts/call-1/result.csv";
            let message = tool_message(&call(tool), artifact_result(path));
            let projected: Value = serde_json::from_str(&message.content).expect("tool json");
            assert!(projected.get("artifactPath").is_none(), "{tool}");
            assert_eq!(
                projected["computePath"],
                format!("/workspace/{path}"),
                "{tool}"
            );
            assert_eq!(
                message
                    .tool_result
                    .as_ref()
                    .and_then(|result| result.artifact_path.as_deref()),
                Some(path),
                "the UI result must retain its artifact path"
            );
        }
    }

    #[test]
    fn transform_results_include_only_a_typed_dataset_on_the_model_wire() {
        let mut result = artifact_result(".ledger/sessions/s/artifacts/call-1/result.csv");
        result.artifact_path = None;
        result.dataset = Some(DatasetRef::TransformResult {
            transform_id: String::from("transform-1"),
            semantic_hash: String::from("semantic-1"),
        });
        let message = tool_message(&call("dataset.transform"), result);
        let projected: Value = serde_json::from_str(&message.content).expect("tool json");
        assert_eq!(
            projected["dataset"],
            json!({
                "kind": "transformResult",
                "transformId": "transform-1",
                "semanticHash": "semantic-1",
            })
        );

        let endpoint = ModelEndpoint {
            id: String::from("local"),
            label: String::from("Local"),
            base_url: String::from("https://example.com/v1"),
            model: String::from("demo"),
            credential_ref: String::new(),
        };
        assert!(projected.get("computePath").is_none());

        let request = tools::model::chat_request(&endpoint, "system", &[message], json!([]))
            .expect("chat request");
        let wire = serde_json::to_string(&request.body).expect("wire json");
        assert!(wire.contains("transformResult"));
        assert!(!wire.contains("computePath"));
        assert!(!wire.contains("artifactPath"));
    }

    #[test]
    fn project_write_keeps_its_readable_generated_path() {
        let message = tool_message(&call("project.write"), artifact_result("out/report.txt"));
        let projected: Value = serde_json::from_str(&message.content).expect("tool json");
        assert_eq!(projected["artifactPath"], "out/report.txt");
        assert!(projected.get("computePath").is_none());
    }
}
