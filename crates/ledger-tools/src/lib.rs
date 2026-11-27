//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.
//!
//! Everything below the tools — workspace storage, extraction, query, diff,
//! context and credentials — lives in `ledger-orchestration` and is re-exported here
//! so existing consumers keep using `ledger_tools::<module>`.

pub mod error;
pub mod tools;
mod workspace;

pub use ledger_orchestration::{
    access, analysis, config, connector_client, context, credentials, dataset, diff, extraction,
    graph, paths, preview, query, scalar, store, tasks, workbench, write_back,
};
pub use workspace::{audit, capabilities, policy, session};

pub use error::ToolError;
pub use ledger_orchestration::DataError;
