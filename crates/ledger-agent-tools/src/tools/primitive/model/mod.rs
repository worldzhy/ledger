//! Model-inference primitives: calling the configured LLM.

#[allow(clippy::module_inception)]
mod model;

pub use model::{
    chat_request, chat_stream, chat_stream_request, test, ChatOutcome, ChatRequest, ModelInferTool,
};

// Re-export the shared tool-layer symbols for sub-modules.
pub(crate) use super::super::{
    head, parse_args, transport_label, wire_tool_name, PreparedCall, Tool, ToolContext,
};
