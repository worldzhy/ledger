//! Bridges the conversation's `container.run` tool to the engine.

use ledger_agent_runtime::run_gate::Execution;
use ledger_agent_tools::error::ToolError;
use ledger_agent_tools::tools::primitive::compute::CommandRunner;
use ledger_error_codes::ErrorCode;
use ledger_types::{RunRecord, RunRequest, SelfCheckReport};
use tauri::{AppHandle, Manager};

use crate::AppState;

pub struct EngineRunner {
    pub app: AppHandle,
    /// Self-check captured when the turn started.
    pub self_check: Option<SelfCheckReport>,
}

#[async_trait::async_trait]
impl CommandRunner for EngineRunner {
    async fn execute(&self, request: RunRequest) -> Result<RunRecord, ToolError> {
        let (lock, execution) = {
            let state = self.app.state::<AppState>();
            let lock = state.project_dir_lock.clone();
            let execution =
                crate::commands::run_execution(&self.app, &state, self.self_check.clone())
                    .map_err(|error| ToolError::Coded {
                        code: error.code,
                        message: error.message,
                    })?;
            (lock, execution)
        };

        // Prepare validates engine/image/self-check without touching the workspace.
        let prepared = execution.prepare().await.map_err(map_engine_error)?;

        // Run mutates the workspace — acquire the gate lock before executing.
        let _guard = lock.lock().await;
        execution
            .run(prepared, request)
            .await
            .map_err(map_engine_error)
    }
}

/// Maps an engine error to the tool error vocabulary.
fn map_engine_error(error: ledger_agent_runtime::AgentRuntimeError) -> ToolError {
    let code = match &error {
        ledger_agent_runtime::AgentRuntimeError::RunNotFound(_) => ErrorCode::NotFound,
        ledger_agent_runtime::AgentRuntimeError::InvalidWorkspace(_) => ErrorCode::InvalidRequest,
        ledger_agent_runtime::AgentRuntimeError::InvalidRequest(_) => ErrorCode::InvalidRequest,
        _ => ErrorCode::Internal,
    };
    ToolError::Coded {
        code,
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_error_keeps_its_code() {
        let mapped = map_engine_error(ledger_agent_runtime::AgentRuntimeError::InvalidRequest(
            "prepare the environment first".into(),
        ));
        assert_eq!(mapped.error_code(), ErrorCode::InvalidRequest);
    }
}
