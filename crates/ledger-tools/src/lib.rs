//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.

mod data;
pub mod error;
pub mod tools;
mod workspace;

pub use ledger_batch as batch;

// Public facade: existing consumers keep using `ledger_tools::<module>`, while
// ownership and dependency direction are enforced inside the three layers.
pub use workspace::{audit, capabilities, config, credentials, policy, session, store};

pub use data::{
    analysis, connector_client, context, dataset, diff, extraction, graph, preview, query, tasks,
    workbench,
};

pub use error::ToolError;
