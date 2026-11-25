//! Query-plane worker. The control plane spawns this binary and sends one
//! JSON request on stdin; the worker writes one JSON response on stdout.
//!
//! The worker owns record-level diff execution and tabular previews, and never
//! receives credentials (ADR-012, ADR-013 decision six).

pub mod diff;
pub mod preview;
pub mod protocol;
pub mod sql;

pub use diff::{run, DiffFailure};
pub use protocol::{
    DiffError, DiffRequest, DiffResponse, Envelope, PreviewRequest, QueryInput, QueryRequest,
    QueryResponse, Request,
};
