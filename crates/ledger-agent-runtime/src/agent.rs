//! Conversation orchestration: the model loop, approval gating and per-session
//! serialization. External capabilities come from `ledger-agent-tools`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use ledger_types::{
    AgentEvent, ApprovalAction, ApprovalDecision, ApprovalRequest, AuthorizationSource,
    ChatMessage, ChatRole, Connection, Locale, ProjectPolicy, ToolCallRecord, ToolCategory,
    ToolResult, ToolStatus,
};

use ledger_agent_context as context;
use ledger_agent_tools::audit::{self, ContextManifest};
use ledger_agent_tools::error::ToolError;
use ledger_agent_tools::session;
use ledger_agent_tools::tools::{self, PreparedCall, Registry, ToolContext};
use ledger_workspace::config;
use ledger_workspace::credentials::{self, CredentialStore};
use ledger_workspace::policy;
use ledger_workspace::store;

use ledger_types::policy::{is_connection_granted, is_granted, ConnectionKey};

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
}

/// Ensures every assistant tool call has a matching tool message.
fn repair_dangling_tool_calls(session: &mut ledger_types::ConversationSession) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < session.messages.len() {
        let calls = if session.messages[index].role == ChatRole::Assistant {
            session.messages[index].tool_calls.clone()
        } else {
            Vec::new()
        };
        if calls.is_empty() {
            index += 1;
            continue;
        }

        let mut end = index + 1;
        while end < session.messages.len() && session.messages[end].role == ChatRole::Tool {
            end += 1;
        }
        let answered: HashSet<String> = session.messages[index + 1..end]
            .iter()
            .filter_map(|message| message.tool_call_id.clone())
            .collect();

        let mut insert_at = end;
        for call in calls {
            if answered.contains(&call.id) {
                continue;
            }
            let mut message = session::new_message(
                ChatRole::Tool,
                format!("工具调用 {} 被中断，没有返回结果。", call.tool),
            );
            message.tool_call_id = Some(call.id.clone());
            message.tool_name = Some(call.tool.clone());
            message.tool_result = Some(ToolResult::failed(
                ledger_agent_tools::error::ErrorCode::Cancelled,
                String::from("会话中断，工具没有返回结果"),
                0,
            ));
            session.messages.insert(insert_at, message);
            insert_at += 1;
            changed = true;
        }
        index = insert_at;
    }
    changed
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
        let mut session = session::load(project_dir, session_id)?;
        // An interrupted turn (app restart, closed approval) can leave an
        // assistant message whose tool calls never got responses. Model APIs
        // reject such history, so close the gaps before sending again.
        if repair_dangling_tool_calls(&mut session) {
            session::save(project_dir, &session)?;
        }

        let is_first_user_message = !session
            .messages
            .iter()
            .any(|message| message.role == ChatRole::User);
        let user_message = session::new_message(ChatRole::User, user_text);
        if is_first_user_message {
            session.title = session::make_title(user_text);
        }
        session::append(&mut session, user_message.clone());
        session::save(project_dir, &session)?;
        self.events
            .emit(AgentEvent::message(session_id, &user_message));

        let settings = config::load_model_file(&self.model_path)?;
        let endpoint = config::resolve_endpoint(&settings, None)?;
        let api_key = if endpoint.credential_ref.is_empty() {
            String::new()
        } else {
            self.credentials.get(&endpoint.credential_ref)?
        };

        let mut chat_policy = policy::load(project_dir)?;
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
        // Surface locally-committed extraction batches, transform products and
        // diff runs so the model knows which DatasetRef inputs `dataset.transform`
        // can target.
        let (extraction_batches, transforms, diff_runs) = tokio::join!(
            ledger_workspace::dataset::list_extractions(project_dir, None, None, 50),
            {
                let pd = project_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    ledger_workspace::transform::list(&pd).unwrap_or_default()
                })
            },
            {
                let pd = project_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    ledger_workspace::dataset::list_diffs(&pd, 50).unwrap_or_default()
                })
            },
        );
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
        let system = system_prompt(
            &context_text,
            &tool_context.connections,
            &extraction_batches,
            &transforms,
            &diff_runs,
            self.locale,
        );
        let session_dir = session::dir(project_dir, session_id)?;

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
            category: ToolCategory::OutboundWrite,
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
            .authorize(session_id, &mut chat_policy, project_dir, &chat_prepared)
            .await?;

        if authorized.source == AuthorizationSource::Denied {
            let notice = session::new_message(ChatRole::System, denied_notice);
            session::append(&mut session, notice.clone());
            session::save(project_dir, &session)?;
            self.events.emit(AgentEvent::message(session_id, &notice));
            self.audit_model_chat(
                &session_dir,
                session_id,
                &chat_call_id,
                &chat_prepared,
                &authorized,
                ToolStatus::Denied,
                0,
                0,
                &chat_started_at,
            )?;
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
                &session_dir,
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
            )?;

            let mut on_delta = |text: &str| {
                self.events
                    .emit(AgentEvent::delta(session_id, &assistant_id, text));
            };
            let chat_request = tools::primitive::model::chat_request(
                &endpoint,
                &system,
                &session.messages,
                self.registry.chat_tools(),
            )?;
            // Audited egress: the serialized body that is actually sent,
            // including the system prompt, history and tool schemas.
            let request_bytes = chat_request.bytes;
            let outcome = tools::primitive::model::chat_stream_request(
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
                        &session_dir,
                        session_id,
                        &call_id,
                        &chat_prepared,
                        &authorized,
                        ToolStatus::Succeeded,
                        request_bytes,
                        duration_ms,
                        &started_at,
                    )?;
                    outcome
                }
                Err(error) => {
                    self.audit_model_chat(
                        &session_dir,
                        session_id,
                        &call_id,
                        &chat_prepared,
                        &authorized,
                        ToolStatus::Failed,
                        request_bytes,
                        duration_ms,
                        &started_at,
                    )?;
                    let notice =
                        session::new_message(ChatRole::System, format!("模型调用失败：{error}"));
                    session::append(&mut session, notice.clone());
                    session::save(project_dir, &session)?;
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
            session::append(&mut session, assistant.clone());
            session::save(project_dir, &session)?;
            self.events
                .emit(AgentEvent::message(session_id, &assistant));

            if outcome.tool_calls.is_empty() {
                self.events.emit(AgentEvent::turn_finished(session_id));
                return Ok(session);
            }

            for call in &outcome.tool_calls {
                let mut tool_policy = policy::load(project_dir)?;
                let (result, record) = self
                    .run_tool_call(
                        session_id,
                        project_dir,
                        &mut tool_policy,
                        &tool_context,
                        &session_dir,
                        call,
                    )
                    .await?;
                let message = tool_message(call, result);
                session::append(&mut session, message.clone());
                session::save(project_dir, &session)?;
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
        let mut session = session::load(project_dir, session_id)?;
        let session_dir = session::dir(project_dir, session_id)?;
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
            audit::append_tool_call(&session_dir, &record)?;
            let notice = session::new_message(
                ChatRole::System,
                "用户拒绝了本次工具调用，没有发送任何内容。",
            );
            session::append(&mut session, notice.clone());
            session::save(project_dir, &session)?;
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
        audit::append_tool_call(&session_dir, &record)?;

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
        session::append(&mut session, message.clone());
        session::save(project_dir, &session)?;
        self.events.emit(AgentEvent::message(session_id, &message));
        self.events
            .emit(AgentEvent::tool_finished(session_id, &record));
        Ok(session)
    }

    async fn run_tool_call(
        &self,
        session_id: &str,
        project_dir: &Path,
        project_policy: &mut ProjectPolicy,
        tool_context: &ToolContext,
        session_dir: &Path,
        call: &ledger_types::ModelToolCall,
    ) -> Result<(ToolResult, Option<ToolCallRecord>), ToolError> {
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
            // outbound write, so no plan exists to read the category from.
            let record = ToolCallRecord::start(
                &call.id,
                &call.tool,
                "",
                ToolCategory::OutboundWrite,
                session_id,
                &started_at,
            )
            .request(
                format!("模型请求在会话内调用 {}", call.tool),
                store::sha256_hex(call.arguments.as_bytes()),
            )
            .authorized(None, Some(AuthorizationSource::Denied))
            .settle(&result, store::now());
            audit::append_tool_call(session_dir, &record)?;
            return Ok((result, Some(record)));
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
                audit::append_tool_call(session_dir, &record)?;
                return Ok((result, Some(record)));
            }
        };

        let prepared = plan.prepared().clone();
        let authorized = self
            .authorize(session_id, project_policy, project_dir, &prepared)
            .await?;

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
            audit::append_tool_call(session_dir, &record)?;
            return Ok((result, Some(record)));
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
        audit::append_tool_call(session_dir, &record)?;
        Ok((result, Some(record)))
    }

    async fn authorize(
        &self,
        session_id: &str,
        policy: &mut ProjectPolicy,
        project_dir: &Path,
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
            });
        }

        if decision.action == ApprovalAction::AllowProject
            && prepared.permanent_allowed
            && remember(policy, prepared, connection_key.as_ref())
        {
            policy::save(project_dir, policy)?;
        }

        let source =
            if decision.action == ApprovalAction::AllowProject && !prepared.permanent_allowed {
                AuthorizationSource::RunOnce
            } else {
                decision.source()
            };
        Ok(Authorized {
            decision: Some(decision),
            source,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_model_chat(
        &self,
        session_dir: &Path,
        session_id: &str,
        call_id: &str,
        prepared: &PreparedCall,
        authorized: &Authorized,
        status: ToolStatus,
        bytes_out: u64,
        duration_ms: u64,
        started_at: &str,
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
        audit::append_tool_call(session_dir, &record)
    }
}

fn tool_message(call: &ledger_types::ModelToolCall, result: ToolResult) -> ChatMessage {
    let content = serde_json::to_string(&result).unwrap_or_else(|_| String::from("{}"));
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

fn extraction_status_label(status: ledger_types::ExtractionStatus) -> &'static str {
    match status {
        ledger_types::ExtractionStatus::Committed => "committed",
        ledger_types::ExtractionStatus::Failed => "failed",
    }
}

fn transform_status_label(status: ledger_types::TransformStatus) -> &'static str {
    status.as_str()
}

fn diff_status_label(status: ledger_types::DiffStatus) -> &'static str {
    match status {
        ledger_types::DiffStatus::Succeeded => "succeeded",
        ledger_types::DiffStatus::Failed => "failed",
    }
}

fn system_prompt(
    context: &str,
    connections: &[Connection],
    extraction_batches: &[ledger_types::ExtractionBatchSummary],
    transforms: &[ledger_types::TransformRecord],
    diff_runs: &[ledger_types::DiffRecord],
    locale: Locale,
) -> String {
    let mut text = context.to_string();
    match locale {
        Locale::Chinese => {
            text.push_str("\n\n## 可用数据连接\n");
            if connections.is_empty() {
                text.push_str("（未配置；需要外部数据时可提示用户先在会话设置中添加只读连接）\n");
            } else {
                for connection in connections {
                    text.push_str(&format!(
                        "- {} | {} | {}\n",
                        connection.connection_id,
                        connection.label,
                        connection.kind.label()
                    ));
                }
            }
            text.push_str("\n## 本地已提交数据\n");
            let any =
                !extraction_batches.is_empty() || !transforms.is_empty() || !diff_runs.is_empty();
            if !any {
                text.push_str("（无；先用 connection_discover / connection_extract / http_fetch 建立数据集，然后用 dataset_transform 做变换）\n");
            } else {
                for batch in extraction_batches {
                    text.push_str(&format!(
                        "- 抽取批次 {} | 连接 {} | 资源 {} | {} 行 | {}\n",
                        batch.extraction_id,
                        batch.connection_id,
                        batch.resource,
                        batch.row_count,
                        extraction_status_label(batch.status)
                    ));
                }
                for transform in transforms {
                    let row_count = transform.row_count.unwrap_or(0);
                    text.push_str(&format!(
                        "- 变换 {}（{}）| {} 行 | {} | 语义 {}\n",
                        transform.transform_id,
                        transform.kind.as_str(),
                        row_count,
                        transform_status_label(transform.status),
                        transform.semantic_hash.as_deref().unwrap_or("-")
                    ));
                }
                for diff in diff_runs {
                    text.push_str(&format!(
                        "- 对比 {} | {} | 发起于 {}\n",
                        diff.diff_id,
                        diff_status_label(diff.status),
                        diff.started_at
                    ));
                }
            }
            text.push_str(
                "\n## 可用工具\n\
                 - project_read / project_write：读写项目目录内 UTF-8 文本，路径必须相对项目目录；不可访问 .ledger 与 .git。\n\
                 - connection_preview：对外部连接执行只读 SQL 探针，产物 CSV 写入会话目录；不产生 TransformRecord，数据行不会进入对话。\n\
                 - connection_discover：读取连接的 catalog，写入 .ledger/connections/<id>/catalog.json。\n\
                 - connection_call：在 MCP 连接上调用一个 action。\n\
                 - connection_extract：对已发现的 catalog 抽取批次，产生 ExtractionRecord + watermark + Parquet。\n\
                 - dataset_transform：对本地已提交数据（抽取批次 / 之前的变换结果 / 项目文件）执行 DuckDB SQL，产生 TransformRecord（kind=adhoc）与内容寻址 parquet 结果；结果可以作为后续 DAG 的输入。\n\
                 - dataset_diff：对比两个文件或数据集，结果写入 .ledger/parquet 并出现在界面的“对比结果”中；用户要求比较两个文件时优先用它。\n\
                 - http_fetch：HTTP/HTTPS 任意方法请求，响应写入项目目录。\n\
                 - compute_run：在项目目录容器内执行命令；项目目录可写、.ledger 只读，默认无网络。\n\
                 - skill_create：仅在用户明确要求创建技能时使用；global 表示全局技能，project 表示项目技能。\n\
                 - task_finalize：仅在用户确认探索期 dry-run 预览后调用，把定稿的回写定义冻结为任务的 deliverable DAG。\n\
                 - model_infer 不在会话内可用，需要时提示用户从显式入口发起。\n\
                 \n先用 project_read 查看现状；对外部数据用 connection_preview 探针或 connection_discover / connection_extract 抽取；对本地已提交数据用 dataset.transform 做 SQL 变换。\n\
                 工具结果只返回路径、行数与列信息，数据行不会进入对话；需要统计时让 SQL 或容器代码直接产出目标文件。",
            );
        }
        Locale::English => {
            text.push_str("\n\n## Available data connections\n");
            if connections.is_empty() {
                text.push_str("(none configured; when external data is needed, ask the user to add a read-only connection in session settings)\n");
            } else {
                for connection in connections {
                    text.push_str(&format!(
                        "- {} | {} | {}\n",
                        connection.connection_id,
                        connection.label,
                        connection.kind.label()
                    ));
                }
            }
            text.push_str("\n## Available local data\n");
            let any =
                !extraction_batches.is_empty() || !transforms.is_empty() || !diff_runs.is_empty();
            if !any {
                text.push_str("(none yet; use connection_discover / connection_extract / http_fetch to create datasets, then dataset.transform to derive new ones)\n");
            } else {
                for batch in extraction_batches {
                    text.push_str(&format!(
                        "- Extraction {} | connection {} | resource {} | {} rows | {}\n",
                        batch.extraction_id,
                        batch.connection_id,
                        batch.resource,
                        batch.row_count,
                        extraction_status_label(batch.status)
                    ));
                }
                for transform in transforms {
                    let row_count = transform.row_count.unwrap_or(0);
                    text.push_str(&format!(
                        "- Transform {} ({}) | {} rows | {} | semantic {}\n",
                        transform.transform_id,
                        transform.kind.as_str(),
                        row_count,
                        transform_status_label(transform.status),
                        transform.semantic_hash.as_deref().unwrap_or("-")
                    ));
                }
                for diff in diff_runs {
                    text.push_str(&format!(
                        "- Diff {} | {} | started {}\n",
                        diff.diff_id,
                        diff_status_label(diff.status),
                        diff.started_at
                    ));
                }
            }
            text.push_str(
                "\n## Available tools\n\
                 - project_read / project_write: read/write UTF-8 text inside the project directory; paths must be relative; .ledger and .git are off-limits.\n\
                 - connection_preview: read-only SQL probe against an external connection; result written as CSV artifact, no TransformRecord produced, no data rows returned.\n\
                 - connection_discover: read a connection's catalog and write it to .ledger/connections/<id>/catalog.json.\n\
                 - connection_call: invoke an action on an MCP connection.\n\
                 - connection_extract: extract a batch from a discovered catalog; produces ExtractionRecord + watermark + Parquet.\n\
                 - dataset_transform: DuckDB SQL over locally-committed data (extraction batches / prior transform results / workspace files); produces an ad-hoc TransformRecord plus its parquet result; the result can be piped into downstream DAG nodes.\n\
                 - dataset_diff: compare two files or datasets; results under .ledger/parquet, shown in the UI Diff results view.\n\
                 - http_fetch: arbitrary HTTP/HTTPS request, response written to project files.\n\
                 - compute_run: run commands inside the project container; project dir writable, .ledger read-only, no networking by default.\n\
                 - skill_create: use only when the user explicitly asks to create a skill.\n\
                 - task_finalize: use only after the user confirms the exploring-phase dry-run preview; freeze the accepted write-back plan as the deliverable DAG.\n\
                 - model_infer is not available inside the conversation.\n\
                 \nStart with project_read to inspect state; probe external data with connection_preview or extract with connection_discover / connection_extract; derive new local data with dataset.transform.\n\
                 Tool results return only paths, row counts and column metadata—data rows never enter the conversation.",
            );
        }
    }
    text
}

fn connection_key(prepared: &PreparedCall) -> Option<ConnectionKey> {
    prepared.policy.as_ref().map(|scope| ConnectionKey {
        connection_id: scope.connection_id.clone(),
        resource: scope.resource.clone(),
        action: scope.action,
        fingerprint: scope.fingerprint.clone(),
    })
}

/// Adds the permanent grant matching the approved call. Connection tools are
/// granted per (connection, resource, action); everything else keeps the
/// legacy tool triple (ADR-007, ADR-011).
fn remember(
    project_policy: &mut ProjectPolicy,
    prepared: &PreparedCall,
    key: Option<&ConnectionKey>,
) -> bool {
    match key {
        Some(key) => policy::grant_connection(project_policy, key),
        None => policy::grant(
            project_policy,
            &prepared.tool,
            &prepared.target,
            prepared.category,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_agent_tools::tools::PolicyScope;
    use ledger_types::{ModelToolCall, PolicyAction};

    #[test]
    fn system_prompt_excludes_unregistered_task_create() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", &[], &[], &[], &[], locale);
            assert!(!prompt.contains("task_create"));
            assert!(prompt.contains("task_finalize"));
        }
    }

    #[test]
    fn repairs_missing_tool_responses() {
        let mut conversation = ledger_types::ConversationSession {
            id: String::from("s"),
            title: String::from("t"),
            created_at: String::from("a"),
            updated_at: String::from("a"),
            pinned: false,
            messages: Vec::new(),
        };
        let mut assistant = session::new_message(ChatRole::Assistant, "");
        assistant.tool_calls = vec![
            ModelToolCall {
                id: String::from("c1"),
                tool: String::from("project.read"),
                arguments: String::from("{}"),
            },
            ModelToolCall {
                id: String::from("c2"),
                tool: String::from("compute.run"),
                arguments: String::from("{}"),
            },
        ];
        conversation.messages.push(assistant);
        let mut answered = session::new_message(ChatRole::Tool, "{}");
        answered.tool_call_id = Some(String::from("c1"));
        conversation.messages.push(answered);

        assert!(repair_dangling_tool_calls(&mut conversation));
        assert_eq!(conversation.messages.len(), 3);
        assert_eq!(conversation.messages[2].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(conversation.messages[2].role, ChatRole::Tool);
        assert!(!repair_dangling_tool_calls(&mut conversation));
    }

    fn prepared(tool: &str, scope: Option<PolicyScope>) -> PreparedCall {
        PreparedCall {
            tool: tool.to_string(),
            target: String::from("sqlite-abc123#abcd"),
            category: ToolCategory::InboundRead,
            summary: String::new(),
            impact: String::new(),
            reversible: true,
            fields: Vec::new(),
            permanent_allowed: true,
            request_hash: String::new(),
            policy: scope,
        }
    }

    fn scope() -> PolicyScope {
        PolicyScope {
            connection_id: String::from("sqlite-abc123"),
            resource: String::from("orders"),
            action: PolicyAction::Read,
            fingerprint: String::from("sqlite-abc123#abcd"),
        }
    }

    #[test]
    fn a_permanent_connection_approval_writes_a_connection_grant() {
        let mut project_policy = ProjectPolicy::default();
        let prepared = prepared("connection.extract", Some(scope()));
        let key = connection_key(&prepared);
        assert!(remember(&mut project_policy, &prepared, key.as_ref()));
        assert!(project_policy.grants.is_empty());
        assert_eq!(project_policy.connection_grants.len(), 1);
        assert!(is_connection_granted(
            &project_policy,
            key.as_ref().expect("key")
        ));
        assert!(!remember(&mut project_policy, &prepared, key.as_ref()));
    }

    #[test]
    fn a_permanent_approval_without_a_connection_keeps_the_tool_triple() {
        let mut project_policy = ProjectPolicy::default();
        let prepared = prepared("http.fetch", None);
        assert!(remember(&mut project_policy, &prepared, None));
        assert!(project_policy.connection_grants.is_empty());
        assert!(is_granted(
            &project_policy,
            "http.fetch",
            "sqlite-abc123#abcd",
            ToolCategory::InboundRead
        ));
    }
}
