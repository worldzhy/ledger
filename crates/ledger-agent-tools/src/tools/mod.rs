pub mod compute;
pub mod connection;
pub mod dataset;
pub mod http;
pub mod model;
pub mod project;
mod script;
mod shared;
mod skill;
mod task;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{Connection, ModelSettings, ResourceLimits, ToolCategory, ToolResult};
use serde_json::Value;

use crate::error::ToolError;
use crate::session;
use ledger_connector_client::{ConnectorClient, UnavailableConnectorClient};
use ledger_settings::config;
use ledger_settings::credentials::CredentialStore;
use ledger_workspace::store;

/// Everything a tool needs at execution time. Built per conversation turn.
pub struct ToolContext {
    pub project_dir: PathBuf,
    pub global_root: PathBuf,
    pub session_id: String,
    pub artifact_dir: PathBuf,
    pub credentials: Arc<dyn CredentialStore>,
    pub http: reqwest::Client,
    pub model_settings: ModelSettings,
    pub connections: Vec<Connection>,
    /// Task created for this conversation, resolved from task provenance.
    pub current_task: Option<ledger_db::TaskRow>,
}

impl ToolContext {
    pub fn load(
        project_dir: &Path,
        global_root: &Path,
        model_path: &Path,
        session_id: &str,
        credentials: Arc<dyn CredentialStore>,
        http: reqwest::Client,
    ) -> Result<Self, ToolError> {
        let artifact_dir = session::dir(project_dir, session_id)?.join("artifacts");
        store::ensure_dir(&artifact_dir)?;
        let connections = config::load_connections(project_dir)?.connections;
        let current_task = ledger_workspace::task::for_session(project_dir, session_id)?;
        let model_settings = config::load_model_file(model_path)?;
        Ok(Self {
            project_dir: project_dir.to_path_buf(),
            global_root: global_root.to_path_buf(),
            session_id: session_id.to_string(),
            artifact_dir,
            credentials,
            http,
            model_settings,
            connections,
            current_task,
        })
    }

    pub fn artifact_file(&self, call_id: &str, name: &str) -> Result<PathBuf, ToolError> {
        store::validate_id(call_id)?;
        let directory = self.artifact_dir.join(call_id);
        store::ensure_dir(&directory)?;
        Ok(directory.join(name))
    }

    pub fn relative(&self, path: &Path) -> String {
        store::relative_path(&self.project_dir, path)
    }

    /// Looks up a connection by its id, failing closed if unknown.
    pub fn connection(&self, id: &str) -> Result<&Connection, ToolError> {
        self.connections
            .iter()
            .find(|c| c.connection_id == id)
            .ok_or_else(|| {
                ToolError::InvalidRequest(format!("connection `{id}` is not configured"))
            })
    }
}

/// Human label for the transport used by an endpoint or URL.
pub fn transport_label(url: &str) -> &'static str {
    if url.starts_with("https") {
        "TLS"
    } else {
        "明文 HTTP（仅建议本地端点）"
    }
}

/// Model APIs only accept `[a-zA-Z0-9_-]` in function names, so the dotted
/// internal names are translated at the wire boundary.
pub fn wire_tool_name(name: &str) -> String {
    name.replace('.', "_")
}

/// Approval-relevant description of a planned call.
#[derive(Debug, Clone)]
pub struct PreparedCall {
    pub tool: String,
    pub target: String,
    pub category: ToolCategory,
    pub summary: String,
    pub impact: String,
    pub reversible: bool,
    pub fields: Vec<String>,
    pub permanent_allowed: bool,
    pub request_hash: String,
    /// Present when the call is authorized per connection resource
    /// (ADR-011 decision five) instead of by the legacy tool triple.
    pub policy: Option<PolicyScope>,
}

/// Connection-level authorization binding of one planned call.
#[derive(Debug, Clone)]
pub struct PolicyScope {
    pub connection_id: String,
    pub resource: String,
    pub action: ledger_types::PolicyAction,
    /// Destination key at planning time; a changed DSN or endpoint voids
    /// existing grants.
    pub fingerprint: String,
}

/// One external capability. Implementations own their schema, argument
/// validation and execution; nothing else needs to know the tool list.
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;

    /// Full OpenAI function object (`{"type":"function", ...}`).
    fn schema(&self) -> Value;

    /// Whether the conversation model may call this tool directly.
    fn chat_exposed(&self) -> bool;

    /// Whether this tool requires an explicit policy grant or approval card.
    fn approval_required(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError>;

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError>;
}

/// The set of tools available to the runtime.
pub struct Registry {
    tools: Vec<Arc<dyn Tool>>,
}

impl Registry {
    /// Tools that need no container engine and no connector host. Used by
    /// tests and by callers that only read data into the workspace.
    pub fn builtin() -> Self {
        Self::with_client(Arc::new(UnavailableConnectorClient::new()))
    }

    /// Adds `compute.run`, backed by the host's engine adapter.
    pub fn with_runner(runner: Arc<dyn compute::CommandRunner>, limits: ResourceLimits) -> Self {
        Self::with_client_and_runner(Arc::new(UnavailableConnectorClient::new()), runner, limits)
    }

    /// Adds the complete application tool surface, including sandboxed Python transforms.
    pub fn with_services(
        client: Arc<dyn ConnectorClient>,
        runner: Arc<dyn compute::CommandRunner>,
        transform_runner: Arc<dyn ledger_workspace::transform_runner::TransformRunner>,
        limits: ResourceLimits,
    ) -> Self {
        let mut tools = Self::standard_tools(client, Some(transform_runner));
        tools.push(Arc::new(compute::ComputeRunTool::new(runner, limits)));
        Self { tools }
    }

    /// Adds `compute.run` and the connector client the dataset tools use.
    pub fn with_client_and_runner(
        client: Arc<dyn ConnectorClient>,
        runner: Arc<dyn compute::CommandRunner>,
        limits: ResourceLimits,
    ) -> Self {
        let mut tools = Self::standard_tools(client, None);
        tools.push(Arc::new(compute::ComputeRunTool::new(runner, limits)));
        Self { tools }
    }

    /// Adds the connector client used by `connection.discover`,
    /// `connection.extract` and `connection.preview`.
    ///
    /// All three connection tools are registered by every constructor; when no
    /// connector host is available the remote tools fail explicitly.
    pub fn with_client(client: Arc<dyn ConnectorClient>) -> Self {
        Self {
            tools: Self::standard_tools(client, None),
        }
    }

    fn standard_tools(
        client: Arc<dyn ConnectorClient>,
        transform_runner: Option<Arc<dyn ledger_workspace::transform_runner::TransformRunner>>,
    ) -> Vec<Arc<dyn Tool>> {
        use connection::{
            ConnectionCallTool, ConnectionDiscoverTool, ConnectionExtractTool,
            ConnectionPreviewTool,
        };
        use dataset::{DatasetDiffTool, DatasetTransformTool};
        use http::HttpFetchTool;
        use model::ModelInferTool;
        use project::{ProjectReadTool, ProjectWriteTool};
        use script::ScriptWriteTool;
        use skill::SkillCreateTool;
        use task::{TaskFinalizeTool, TaskUpdateDagTool, TaskUpdateDescriptionTool};

        vec![
            Arc::new(ProjectReadTool),
            Arc::new(ProjectWriteTool),
            Arc::new(ScriptWriteTool),
            Arc::new(SkillCreateTool),
            Arc::new(TaskFinalizeTool),
            Arc::new(TaskUpdateDagTool),
            Arc::new(TaskUpdateDescriptionTool),
            Arc::new(ConnectionPreviewTool::new(client.clone())),
            Arc::new(HttpFetchTool),
            Arc::new(ModelInferTool),
            Arc::new(ConnectionDiscoverTool::new(client.clone())),
            Arc::new(ConnectionExtractTool::new(client.clone())),
            Arc::new(ConnectionCallTool::new(client.clone())),
            Arc::new(DatasetTransformTool::new(transform_runner)),
            Arc::new(DatasetDiffTool),
        ]
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools.iter().find(|tool| tool.name() == name)
    }

    /// Function definitions sent with a chat request.
    pub fn chat_tools(&self) -> Value {
        Value::Array(
            self.tools
                .iter()
                .filter(|tool| tool.chat_exposed())
                .map(|tool| {
                    let mut schema = tool.schema();
                    if let Some(Value::String(name)) = schema.pointer_mut("/function/name") {
                        *name = wire_tool_name(name);
                    }
                    schema
                })
                .collect(),
        )
    }

    /// Resolves a model-provided wire name back to the internal tool name.
    pub fn resolve_wire(&self, name: &str) -> Option<&str> {
        self.tools
            .iter()
            .find(|tool| wire_tool_name(tool.name()) == name)
            .map(|tool| tool.name())
    }

    /// Parses model-provided arguments into an executable, approvable plan.
    pub fn plan(
        &self,
        tool: &str,
        arguments: &str,
        ctx: &ToolContext,
    ) -> Result<ToolPlan, ToolError> {
        let target = self
            .get(tool)
            .ok_or_else(|| ToolError::UnknownTool(tool.to_string()))?;
        let value: Value = if arguments.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            serde_json::from_str(arguments).map_err(|error| {
                ToolError::InvalidRequest(format!("invalid tool arguments: {error}"))
            })?
        };
        let request_hash = store::sha256_hex(arguments.as_bytes());
        let mut prepared = target.prepare(&value, ctx)?;
        if prepared.request_hash.is_empty() {
            prepared.request_hash = request_hash;
        }
        Ok(ToolPlan {
            prepared,
            tool: target.clone(),
            arguments: value,
        })
    }
}

pub struct ToolPlan {
    prepared: PreparedCall,
    tool: Arc<dyn Tool>,
    arguments: Value,
}

impl ToolPlan {
    pub fn prepared(&self) -> &PreparedCall {
        &self.prepared
    }

    pub fn approval_required(&self) -> bool {
        self.tool.approval_required()
    }

    /// Runs the call. Operational failures become a failed `ToolResult` so the
    /// model can correct itself and the audit still records the attempt.
    pub async fn execute(self, ctx: &ToolContext, call_id: &str) -> ToolResult {
        let started = std::time::Instant::now();
        let result = self.tool.execute(&self.arguments, ctx, call_id).await;
        let duration_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(mut outcome) => {
                outcome.duration_ms = duration_ms;
                outcome
            }
            Err(error) => ToolResult::failed(error.error_code(), error.to_string(), duration_ms),
        }
    }
}

pub(crate) fn parse_args<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, ToolError> {
    serde_json::from_value(args.clone())
        .map_err(|error| ToolError::InvalidRequest(format!("invalid tool arguments: {error}")))
}

/// Truncates a string for approval cards and audit summaries.
pub(crate) fn head(text: &str, limit: usize) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut result: String = compact.chars().take(limit).collect();
    if compact.chars().count() > limit {
        result.push('…');
    }
    result
}

/// Upper bound of the JSON summary fed back to the model.
const MAX_TEXT: usize = 8_000;

/// Truncates a JSON value for the model feedback channel, returning the
/// truncated text and whether truncation happened.
pub(crate) fn bounded_text(value: &Value) -> (String, bool) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| String::from("{}"));
    if text.chars().count() <= MAX_TEXT {
        return (text, false);
    }
    (text.chars().take(MAX_TEXT).collect(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn wire_names_are_api_safe_and_reversible() {
        let registry = Registry::builtin();
        let schemas = registry.chat_tools();
        let schemas = schemas.as_array().expect("tool array");
        assert!(!schemas.is_empty());

        for schema in schemas {
            let wire = schema
                .pointer("/function/name")
                .and_then(Value::as_str)
                .expect("function name");
            assert!(
                wire.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{wire} is not accepted by model APIs"
            );
            let internal = registry.resolve_wire(wire).expect("internal name");
            assert_eq!(wire_tool_name(internal), wire);
        }
    }

    /// Guards NRM-07: wire uniqueness must hold for every registered tool, not
    /// just the chat-exposed subset (the chat schema omits `model.infer` and
    /// `compute.run`).
    #[test]
    fn wire_names_cover_every_registered_tool() {
        let registry = Registry::builtin();
        let mut canonical: Vec<String> = Vec::new();
        let mut wires: Vec<String> = Vec::new();
        for tool in &registry.tools {
            let name = tool.name();
            let wire = wire_tool_name(name);
            assert!(
                wire.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{wire} is not accepted by model APIs"
            );
            assert_eq!(
                registry.resolve_wire(&wire).expect("internal name"),
                name,
                "{wire} does not round-trip"
            );
            canonical.push(name.to_string());
            wires.push(wire);
        }

        let unique = |values: &[String]| values.iter().collect::<BTreeSet<_>>().len();
        assert_eq!(
            unique(&canonical),
            canonical.len(),
            "canonical names collide"
        );
        assert_eq!(unique(&wires), wires.len(), "wire names collide");

        let mut sorted = canonical.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            vec![
                "compute.run", // only with a runner; not in `builtin()`
                "connection.call",
                "connection.discover",
                "connection.extract",
                "connection.preview",
                "dataset.diff",
                "dataset.transform",
                "http.fetch",
                "model.infer",
                "project.read",
                "project.write",
                "script.write",
                "skill.create",
                "task.finalize",
                "task.update_dag",
                "task.update_description",
            ]
            .into_iter()
            .filter(|name| registry.get(name).is_some())
            .map(String::from)
            .collect::<Vec<_>>(),
            "builtin registry drifted from the documented tool set"
        );
    }
}
