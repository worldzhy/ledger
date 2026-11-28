//! Application service layer (ADR-018 decision three).
//!
//! Owns task run orchestration, analysis registration and the run gate so the
//! IPC layer stays a thin adapter. Dependencies point at the domain and
//! capability crates only: `ledger-app` → `ledger-core` / `ledger-engine` /
//! `ledger-agent-tools`.

mod blocking;
mod error;
mod project;
mod run;

pub use error::Error;
pub use project::{build_snapshot, cleanup_stale_staging, ProjectService, SnapshotRequest};
pub use run::{report_covers, PreparedStart, RunEnvironment, RunService, RunTrigger};
