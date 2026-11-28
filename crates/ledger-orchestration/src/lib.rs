//! Data plane: workspace storage, extraction, query, diff and context.
//!
//! This crate owns everything that turns a workspace into immutable datasets
//! and back. It never knows about approvals, audit or the conversation
//! runtime; `ledger-tools` builds those on top.

pub mod access;
pub mod analysis;
pub use ledger_connector_client::{
    ConnectorClient, HostHealth, StdioConnectorClient, UnavailableConnectorClient,
};
pub use ledger_settings::{config, credentials, policy};
pub mod context;
pub mod dataset;
pub mod diff;
pub mod error;
pub mod extraction;
pub(crate) mod failure;
pub mod graph;
pub mod paths;
pub mod preview;
pub mod query;
pub mod scalar;
pub mod store;
pub mod tasks;
pub mod workbench;
pub mod write_back;

pub use error::DataError;
