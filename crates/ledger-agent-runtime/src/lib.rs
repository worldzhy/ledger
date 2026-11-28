//! Agent runtime: the conversation loop (ADR-024 decision ten, merged from
//! ledger-agent) plus the container execution plane (formerly ledger-engine).
//!
//! - `agent` is the model loop: approval gating, per-session serialization.
//! - `execute`/`image`/`detect`/`snapshot`/`project_dir_summary`/`checks`/
//!   `command`/`container`/`deps`/`selfcheck` are the container execution plane.

pub mod agent;
pub mod checks;
pub mod command;
pub mod container;
pub mod deps;
pub mod detect;
pub mod error;
pub mod execute;
pub mod image;
pub mod project_dir_summary;
pub mod selfcheck;
pub mod snapshot;

pub use error::EngineError;
