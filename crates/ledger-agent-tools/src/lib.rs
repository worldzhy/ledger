//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent-runtime`.
//!
//! Workspace storage, extraction, query, diff and context live in
//! `ledger-workspace`; credentials and policy IO live in `ledger-settings`.
//! Consumers depend on those crates directly. This crate only hosts agent tool
//! adapters and the control-plane workspace state (audit / capabilities / session).

pub mod audit;
pub mod capabilities;
pub mod error;
pub mod session;
pub mod tools;

pub use error::ToolError;
pub use ledger_workspace::WorkspaceError;
