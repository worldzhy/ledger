//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.

pub mod audit;
pub use ledger_batch as batch;
pub mod config;
pub mod connector_client;
pub mod context;
pub mod credentials;
pub mod dataset;
pub mod diff;
pub mod error;
pub mod extraction;
pub mod graph;
pub mod policy;
pub mod preview;
pub mod session;
pub mod store;
pub mod tasks;
pub mod tools;
pub mod workbench;

pub use error::ToolError;
