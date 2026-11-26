//! Bridges the conversation's `container.run` tool to `ledger-engine`.

use std::path::Path;

use async_trait::async_trait;
use ledger_core::{RunRecord, RunRequest, SelfCheckReport};
use ledger_tools::error::ToolError;
use ledger_tools::tools::run::CommandRunner;
use tauri::{AppHandle, Manager};

use crate::AppState;

pub struct EngineRunner {
    pub app: AppHandle,
    /// Self-check captured when the turn started.
    pub self_check: Option<SelfCheckReport>,
}

#[async_trait]
impl CommandRunner for EngineRunner {
    async fn execute(
        &self,
        _workspace: &Path,
        request: RunRequest,
    ) -> Result<RunRecord, ToolError> {
        let service = {
            let state = self.app.state::<AppState>();
            crate::commands::run_service(&self.app, &state, self.self_check.clone())
                .map_err(|error| ToolError::Engine(error.message))?
        };
        service
            .execute(request)
            .await
            .map_err(|error| ToolError::Engine(error.message().to_string()))
    }
}
