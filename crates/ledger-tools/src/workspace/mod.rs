//! Workspace-owned state that belongs to the host: sessions, audit, policy
//! and capability detection.
//!
//! Storage primitives, credentials and connection config live in
//! `ledger-orchestration`; they are re-exported at the crate root.

pub mod audit;
pub mod capabilities;
pub mod policy;
pub mod session;
