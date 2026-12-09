//! HTTP-domain primitives: generic HTTP fetch channel.

pub(crate) use super::shared::*;

mod fetch;

pub use fetch::HttpFetchTool;
