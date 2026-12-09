//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.
//!
//! Workspace storage, extraction, query, diff, context, credentials, policy
//! IO and other data-plane mechanics live in `ledger-workspace`; consumers
//! depend on it directly. This crate only hosts agent tool adapters and the
//! control-plane workspace state (audit / capabilities / session).

pub mod audit;
pub mod capabilities;
pub mod error;
pub mod session;
pub mod tools;

pub use error::ToolError;
pub use ledger_workspace::WorkspaceError;
