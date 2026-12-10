use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ledger_agent_runtime::conversation::{AgentRuntime, ApprovalGate, EventSink};
use ledger_agent_tools::ToolError;
use ledger_settings::credentials::KeychainStore;
use ledger_types::{AgentEvent, ApprovalAction, ApprovalDecision, ApprovalRequest, Locale};
use ledger_workspace::store;
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

pub const AGENT_EVENT: &str = "conversation://event";
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(600);

pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub sender: oneshot::Sender<ApprovalDecision>,
}

pub type PendingApprovals = Arc<Mutex<HashMap<(String, String), PendingApproval>>>;

pub struct TauriEvents {
    app: AppHandle,
}

impl EventSink for TauriEvents {
    fn emit(&self, event: AgentEvent) {
        let _ = self.app.emit(AGENT_EVENT, event);
    }
}

pub struct TauriApproval {
    app: AppHandle,
    pending: PendingApprovals,
}

impl TauriApproval {
    pub fn new(app: AppHandle, pending: PendingApprovals) -> Self {
        Self { app, pending }
    }
}

#[async_trait]
impl ApprovalGate for TauriApproval {
    async fn decide(
        &self,
        session_id: &str,
        request: &ApprovalRequest,
    ) -> Result<ApprovalDecision, ToolError> {
        let (sender, receiver) = oneshot::channel();
        let key = (session_id.to_string(), request.id.clone());
        {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| ToolError::Protocol(String::from("approval lock poisoned")))?;
            if guard.contains_key(&key) {
                return Err(ToolError::Protocol(String::from("duplicate approval id")));
            }
            guard.insert(
                key.clone(),
                PendingApproval {
                    request: request.clone(),
                    sender,
                },
            );
        }

        let _ = self
            .app
            .emit(AGENT_EVENT, AgentEvent::approval(session_id, request));

        match tokio::time::timeout(APPROVAL_TIMEOUT, receiver).await {
            Ok(Ok(decision)) => Ok(decision),
            _ => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&key);
                }
                Ok(denied())
            }
        }
    }
}

pub fn denied() -> ApprovalDecision {
    ApprovalDecision {
        action: ApprovalAction::Deny,
        decided_at: store::now(),
    }
}

/// Companion processes and resource limits the tool registry needs.
pub struct ToolServices {
    pub runner: Arc<dyn ledger_agent_tools::tools::compute::CommandRunner>,
    pub connector: Arc<dyn ledger_connector_client::ConnectorClient>,
    pub limits: ledger_types::ResourceLimits,
    pub transform_runner: Arc<dyn ledger_workspace::transform_runner::TransformRunner>,
}

/// Location of the active project directory and the two global directories a
/// runtime reads before it can start a turn.
pub struct RuntimePaths {
    pub project_dir: PathBuf,
    pub global_root: PathBuf,
    pub model_path: PathBuf,
}

pub fn runtime(
    paths: RuntimePaths,
    app: AppHandle,
    pending: PendingApprovals,
    locks: ledger_agent_runtime::conversation::TurnLocks,
    http: reqwest::Client,
    services: ToolServices,
    locale: Locale,
) -> AgentRuntime {
    AgentRuntime {
        project_dir: paths.project_dir,
        global_root: paths.global_root,
        model_path: paths.model_path,
        credentials: Arc::new(KeychainStore::new()),
        approval: Arc::new(TauriApproval::new(app.clone(), pending)),
        events: Arc::new(TauriEvents { app }),
        http,
        registry: Arc::new(ledger_agent_tools::tools::Registry::with_services(
            services.connector,
            services.runner,
            services.transform_runner,
            services.limits,
        )),
        locks,
        max_steps: 12,
        locale,
    }
}
