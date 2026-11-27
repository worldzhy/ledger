//! Host-side external capabilities: tools, approvals, sessions, audit and
//! configuration (ADR-007). The conversation loop lives in `ledger-agent`.
//!
//! Workspace storage, extraction, query, diff, context, credentials, policy
//! IO and other data-plane mechanics live in `ledger-orchestration`; consumers
//! depend on it directly. This crate only hosts agent tool adapters and the
//! control-plane workspace state (audit / capabilities / policy / session).

pub mod error;
pub mod tools;
mod workspace;

pub use workspace::{audit, capabilities, policy, session};

pub use error::ToolError;
pub use ledger_orchestration::DataError;
