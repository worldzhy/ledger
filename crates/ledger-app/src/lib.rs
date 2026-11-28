//! Application service layer (ADR-018 decision three).
//!
//! Owns task run orchestration, analysis registration and the run gate so the
//! IPC layer stays a thin adapter. Dependencies point at the domain and
//! capability crates only: `ledger-app` → `ledger-core` / `ledger-engine` /
//! `ledger-agent-tools`.

mod blocking;
mod error;
mod run;
mod workspace;

pub use error::Error;
pub use run::{report_covers, RunEnvironment, RunService, RunTrigger};
pub use workspace::{build_snapshot, cleanup_stale_staging, SnapshotRequest, WorkspaceService};
