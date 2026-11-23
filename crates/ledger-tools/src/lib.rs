//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.

pub mod audit;
pub mod config;
pub mod context;
pub mod credentials;
pub mod error;
pub mod graph;
pub mod policy;
pub mod preview;
pub mod session;
pub mod store;
pub mod tasks;
pub mod tools;

pub use error::ToolError;
