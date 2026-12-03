//! Channel primitives: one atomic call against an external channel.
//!
//! This layer exposes no business orchestration — two-phase gates, batch
//! comparison and workspace entities live in the `business` layer.

pub mod compute;
pub mod connection;
pub mod dataset;
pub mod http;
pub mod model;
pub mod project;
pub(crate) mod shared;
