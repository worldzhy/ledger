//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.

mod data;
pub mod error;
pub mod tools;
mod workspace;

pub use ledger_batch as batch;

// Public facade: existing consumers keep using `ledger_tools::<module>`, while
// ownership and dependency direction are enforced inside the three layers.
pub use workspace::{audit, config, credentials, policy, session, store};

pub mod connector_client;
pub mod context;
pub mod dataset;
pub mod diff;
pub mod extraction;
pub mod graph;
pub mod preview;
pub mod tasks;
pub mod workbench;

pub use error::ToolError;
