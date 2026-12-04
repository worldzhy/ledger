//! Data plane: project_dir storage, extraction, query, diff and context.
//!
//! This crate owns everything that turns a project_dir into immutable datasets
//! and back. It never knows about approvals, audit or the conversation
//! runtime; `ledger-agent-tools` builds those on top.

pub mod transform;
pub use ledger_agent_context::{is_cn_mobile, is_date, is_email};
pub use ledger_connector_client::{
    ConnectorClient, ConnectorClientError, HostHealth, StdioConnectorClient,
    UnavailableConnectorClient,
};
pub use ledger_settings::{config, credentials, policy};
pub mod dag;
pub mod dataset;
pub mod deliver;
pub mod diff;
pub mod error;
pub mod executor;
pub mod extraction;
pub(crate) mod failure;
pub mod paths;
pub mod preview;
pub mod query;
pub mod scalar;
pub mod sql_safety;
pub mod store;
pub mod transform_runner;
pub mod workbench;

pub use error::WorkspaceError;
