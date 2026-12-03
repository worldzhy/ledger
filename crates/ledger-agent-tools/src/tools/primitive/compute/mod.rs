//! Code execution primitives: running commands inside a container engine.

mod container;

pub use container::{CommandRunner, ComputeRunTool};

// Re-export the shared tool-layer symbols for sub-modules.
pub(crate) use super::super::{head, parse_args, PreparedCall, Tool, ToolContext};
