//! File, table, artifact and context operations.

pub mod access;
pub mod analysis;
pub mod connector_client;
pub mod context;
pub mod dataset;
pub mod diff;
pub mod extraction;
pub(crate) mod failure;
pub mod graph;
pub mod preview;
pub mod query;
pub(crate) mod query_worker;
pub(crate) mod scalar;
pub mod tasks;
pub mod workbench;
