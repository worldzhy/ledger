//! Project-domain primitives: workspace file inspection and editing.

pub(crate) use super::shared::*;

mod file;

pub use file::{ProjectReadTool, ProjectWriteTool};
