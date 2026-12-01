//! Data plane: project_dir storage, extraction, query, diff and context.
//!
//! This crate owns everything that turns a project_dir into immutable datasets
//! and back. It never knows about approvals, audit or the conversation
//! runtime; `ledger-agent-tools` builds those on top.

pub mod analysis;
pub use ledger_agent_context::{is_cn_mobile, is_date, is_email};
pub use ledger_connector_client::{
    ConnectorClient, ConnectorClientError, HostHealth, StdioConnectorClient,
    UnavailableConnectorClient,
};
pub use ledger_settings::{config, credentials, policy};
pub mod dataset;
pub mod dag;
pub mod diff;
pub mod error;
pub mod extraction;
pub(crate) mod failure;
pub mod paths;
pub mod preview;
pub mod query;
pub mod scalar;
pub mod store;
pub mod workbench;
pub mod deliver;
pub mod executor;

pub use error::DataError;
