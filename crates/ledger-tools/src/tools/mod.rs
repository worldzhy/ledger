pub mod db;
pub mod fetch;
pub mod model;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ledger_core::{ConnectionProfile, ModelSettings, ToolCategory, ToolResult};
use serde_json::Value;

use crate::config;
use crate::credentials::CredentialStore;
use crate::error::ToolError;
use crate::session;
use crate::store;

/// Everything a tool needs at execution time. Built per conversation turn.
pub struct ToolContext {
    pub workspace: PathBuf,
    pub session_id: String,
    pub artifact_dir: PathBuf,
    pub credentials: Arc<dyn CredentialStore>,
    pub http: reqwest::Client,
    pub model_settings: ModelSettings,
    pub connections: Vec<ConnectionProfile>,
}

impl ToolContext {
    pub fn load(
        workspace: &Path,
        session_id: &str,
        credentials: Arc<dyn CredentialStore>,
        http: reqwest::Client,
    ) -> Result<Self, ToolError> {
        let artifact_dir = session::dir(workspace, session_id)?.join("artifacts");
        store::ensure_dir(&artifact_dir)?;
        let connections = config::load_connections(workspace)?.connections;
        let model_settings = config::load_model(workspace)?;
        Ok(Self {
            workspace: workspace.to_path_buf(),
            session_id: session_id.to_string(),
            artifact_dir,
            credentials,
            http,
            model_settings,
            connections,
        })
    }

    pub fn artifact_file(&self, call_id: &str, name: &str) -> Result<PathBuf, ToolError> {
        store::validate_id(call_id)?;
        let directory = self.artifact_dir.join(call_id);
        store::ensure_dir(&directory)?;
        Ok(directory.join(name))
    }

    pub fn relative(&self, path: &Path) -> String {
        store::relative_path(&self.workspace, path)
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
}

pub struct ToolPlan {
    prepared: PreparedCall,
    action: Action,
}

enum Action {
    DbQuery(db::DbQueryInput),
    DataFetch(fetch::FetchInput),
    ModelInfer(model::ModelInferInput),
}

impl ToolPlan {
    pub fn prepared(&self) -> &PreparedCall {
        &self.prepared
    }

    /// Runs the call. Operational failures become a failed `ToolResult` so the
    /// model can correct itself and the audit still records the attempt.
    pub async fn execute(self, ctx: &ToolContext, call_id: &str) -> ToolResult {
        let started = std::time::Instant::now();
        let result = match self.action {
            Action::DbQuery(input) => db::execute(&input, ctx, call_id).await,
            Action::DataFetch(input) => fetch::execute(&input, ctx, call_id).await,
            Action::ModelInfer(input) => model::execute_infer(&input, ctx, call_id).await,
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(mut outcome) => {
                outcome.duration_ms = duration_ms;
                outcome
            }
            Err(error) => ToolResult::failed(error.code(), error.to_string(), duration_ms),
        }
    }
}

/// Parses model-provided arguments into an executable, approvable plan.
pub fn plan(tool: &str, arguments: &str, ctx: &ToolContext) -> Result<ToolPlan, ToolError> {
    let value: Value = if arguments.trim().is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(arguments).map_err(|error| {
            ToolError::InvalidRequest(format!("invalid tool arguments: {error}"))
        })?
    };
    let request_hash = store::sha256_hex(arguments.as_bytes());

    let (mut prepared, action) = match tool {
        "db.query" => {
            let input: db::DbQueryInput = parse(value)?;
            let prepared = input.prepare(ctx)?;
            (prepared, Action::DbQuery(input))
        }
        "data.fetch" => {
            let input: fetch::FetchInput = parse(value)?;
            let prepared = input.prepare(ctx)?;
            (prepared, Action::DataFetch(input))
        }
        "model.infer" => {
            let input: model::ModelInferInput = parse(value)?;
            let prepared = input.prepare(ctx)?;
            (prepared, Action::ModelInfer(input))
        }
        other => return Err(ToolError::UnknownTool(other.to_string())),
    };
    prepared.request_hash = request_hash;
    Ok(ToolPlan { prepared, action })
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ToolError> {
    serde_json::from_value(value)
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
