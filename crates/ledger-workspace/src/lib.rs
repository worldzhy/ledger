//! Data plane: project_dir storage, extraction, query, diff and context.
//!
//! This crate owns everything that turns a project_dir into immutable datasets
//! and back. It never knows about approvals, audit or the conversation
//! runtime; `ledger-agent-tools` builds those on top.

pub mod dag;
pub mod deliver;
pub mod diff;
pub mod error;
pub mod executor;
pub mod extraction;
pub(crate) mod failure;
pub mod paths;
pub mod preview;
pub mod schema;
pub mod sql_safety;
pub mod store;
pub mod task;
pub mod transform;
pub mod transform_runner;
pub mod workbench;

pub use error::WorkspaceError;
