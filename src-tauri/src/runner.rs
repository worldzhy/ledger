//! Bridges the conversation's `container.run` tool to `ledger-engine`.

use std::path::Path;

use async_trait::async_trait;
use ledger_core::{RunRecord, RunRequest, SelfCheckReport};
use ledger_tools::error::ToolError;
use ledger_tools::tools::run::CommandRunner;
use tauri::AppHandle;

use crate::{commands, AppConfig};

pub struct EngineRunner {
    pub app: AppHandle,
    pub config: AppConfig,
    pub self_check: Option<SelfCheckReport>,
}

#[async_trait]
impl CommandRunner for EngineRunner {
    async fn execute(
        &self,
        _workspace: &Path,
        request: RunRequest,
    ) -> Result<RunRecord, ToolError> {
        commands::execute_in_workspace(&self.app, &self.config, self.self_check.as_ref(), request)
            .await
            .map_err(|error| ToolError::Engine(error.message))
    }
}
