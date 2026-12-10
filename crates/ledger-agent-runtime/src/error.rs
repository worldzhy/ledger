#[derive(Debug, thiserror::Error)]
pub enum AgentRuntimeError {
    #[error("container engine `{0}` is not available")]
    EngineUnavailable(String),
    #[error("{0}")]
    InvalidRequest(String),
    #[error("workspace `{0}` is not a directory")]
    InvalidWorkspace(String),
    #[error("command failed: {command}\n{detail}")]
    CommandFailed { command: String, detail: String },
    #[error("run `{0}` was not found in the workspace")]
    RunNotFound(String),
    #[error("invalid snapshot: {0}")]
    InvalidSnapshot(String),
    #[error("{0}")]
    DependencyFailed(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("database error: {0}")]
    Database(#[from] ledger_db::DbError),
}

/// Joins a command line for error messages.
pub fn format_command(binary: impl AsRef<std::ffi::OsStr>, args: &[String]) -> String {
    let mut line = binary.as_ref().to_string_lossy().into_owned();
    for arg in args {
        line.push(' ');
        if arg.contains(' ') {
            line.push('"');
            line.push_str(arg);
            line.push('"');
        } else {
            line.push_str(arg);
        }
    }
    line
}
