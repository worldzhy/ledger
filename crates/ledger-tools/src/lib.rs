//! Host-side external tools, approvals, audit and the conversation agent loop
//! (ADR-007, ADR-008).

pub mod agent;
pub mod audit;
pub mod config;
pub mod context;
pub mod credentials;
pub mod error;
pub mod policy;
pub mod session;
pub mod store;
pub mod tools;

pub use error::ToolError;
