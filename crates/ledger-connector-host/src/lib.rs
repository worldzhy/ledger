//! Connector host process (ADR-011 decision four, ADR-012 decision three).
//!
//! The control plane spawns this binary and speaks one JSON request and one
//! JSON response per line over stdin/stdout. Connector implementations load
//! here, never in the control plane.

pub mod connector;
pub mod connectors;
pub mod paths;
pub mod registry;
pub mod server;

pub use registry::Registry;
pub use server::{handle, serve};
