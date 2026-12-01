//! Workspace-entity tools: operations on durable workspace business entities
//! (prompt skills; task finalize is the only task-side entry left — task
//! creation now lives in the data-plane `restore_create_task` Tauri command).

mod finalize;
mod skill;

pub use finalize::TaskFinalizeTool;
pub use skill::SkillCreateTool;

// Re-export the shared tool-layer symbols for sub-modules.
pub(crate) use super::super::{parse_args, PreparedCall, Tool, ToolContext};
