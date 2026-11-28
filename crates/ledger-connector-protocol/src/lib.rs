//! Contract between the control plane and the connector host process
//! (ADR-011 decision four, ADR-012 decision three).
//!
//! One request and one response per line of JSON on stdin/stdout. The control
//! plane owns staging, commits, manifests, watermarks and verification; the host
//! only reads the source and writes the paths a request names.
//!
//! This crate carries wire types only. The in-process `Connector` trait stays a
//! host-side implementation detail (implementation spec §5).

pub mod protocol;

pub use ledger_error_codes::ErrorCode;
pub use protocol::*;
