//! Agent runtime: the conversation loop (ADR-024 decision ten, merged from
//! ledger-agent) plus the container execution plane (formerly ledger-engine).
//!
//! - `conversation` is the model loop: approval gating, per-session serialization.
//! - `execute`/`image`/`detect`/`snapshot`/`project_dir_summary`/`checks`/
//!   `command`/`container`/`deps`/`selfcheck`/`reclaim` are the container
//!   execution plane.
//! - `run_gate` orchestrates container execution with the gate (engine check,
//!   image readiness, self-check coverage) and the Execution trait for test
//!   injection.
//! - `snapshot_lifecycle` provides snapshot restore, disk usage, first-screen
//!   snapshot assembly and staging cleanup. The caller is responsible for
//!   acquiring the workspace lock before calling any mutating function.

pub mod checks;
pub mod command;
pub mod container;
pub mod conversation;
pub mod deps;
pub mod detect;
pub mod error;
pub mod execute;
pub mod image;
pub mod project_dir_summary;
pub mod reclaim;
pub mod run_gate;
pub mod selfcheck;
pub mod snapshot;
pub mod snapshot_lifecycle;

pub use error::AgentRuntimeError;
