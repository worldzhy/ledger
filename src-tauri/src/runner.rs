//! Bridges the conversation's `container.run` tool to `ledger-engine`.

use async_trait::async_trait;
use ledger_agent_tools::error::ToolError;
use ledger_agent_tools::tools::primitive::compute::CommandRunner;
use ledger_types::{RunRecord, RunRequest, SelfCheckReport};
use tauri::{AppHandle, Manager};

use crate::AppState;

pub struct EngineRunner {
    pub app: AppHandle,
    /// Self-check captured when the turn started.
    pub self_check: Option<SelfCheckReport>,
}

#[async_trait]
impl CommandRunner for EngineRunner {
    async fn execute(&self, request: RunRequest) -> Result<RunRecord, ToolError> {
        let service = {
            let state = self.app.state::<AppState>();
            crate::commands::run_service(&self.app, &state, self.self_check.clone()).map_err(
                |error| ToolError::Coded {
                    code: error.code,
                    message: error.message,
                },
            )?
        };
        service.execute(request).await.map_err(map_service_error)
    }
}

/// Forwards the service's code instead of collapsing every failure into the
/// engine's internal code, so the model can tell a missing environment apart
/// from a broken one.
fn map_service_error(error: ledger_app::Error) -> ToolError {
    ToolError::Coded {
        code: error.code(),
        message: error.message().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_error_codes::ErrorCode;

    #[test]
    fn service_error_keeps_its_code() {
        let mapped = map_service_error(ledger_app::Error::invalid_request(
            "prepare the environment first",
        ));
        assert_eq!(mapped.error_code(), ErrorCode::InvalidRequest);
    }
}
