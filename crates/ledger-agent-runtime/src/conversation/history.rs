use std::collections::HashSet;

use ledger_agent_tools::session;
use ledger_types::{ChatRole, ToolResult};

/// Ensures every assistant tool call has a matching tool message.
pub(super) fn repair_dangling_tool_calls(session: &mut ledger_types::ConversationSession) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < session.messages.len() {
        let calls = if session.messages[index].role == ChatRole::Assistant {
            session.messages[index].tool_calls.clone()
        } else {
            Vec::new()
        };
        if calls.is_empty() {
            index += 1;
            continue;
        }

        let mut end = index + 1;
        while end < session.messages.len() && session.messages[end].role == ChatRole::Tool {
            end += 1;
        }
        let answered: HashSet<String> = session.messages[index + 1..end]
            .iter()
            .filter_map(|message| message.tool_call_id.clone())
            .collect();

        let mut insert_at = end;
        for call in calls {
            if answered.contains(&call.id) {
                continue;
            }
            let mut message = session::new_message(
                ChatRole::Tool,
                format!("工具调用 {} 被中断，没有返回结果。", call.tool),
            );
            message.tool_call_id = Some(call.id.clone());
            message.tool_name = Some(call.tool.clone());
            message.tool_result = Some(ToolResult::failed(
                ledger_agent_tools::error::ErrorCode::Cancelled,
                String::from("会话中断，工具没有返回结果"),
                0,
            ));
            session.messages.insert(insert_at, message);
            insert_at += 1;
            changed = true;
        }
        index = insert_at;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::ModelToolCall;

    #[test]
    fn repairs_missing_tool_responses() {
        let mut conversation = ledger_types::ConversationSession {
            id: String::from("s"),
            title: String::from("t"),
            created_at: String::from("a"),
            updated_at: String::from("a"),
            pinned: false,
            messages: Vec::new(),
        };
        let mut assistant = session::new_message(ChatRole::Assistant, "");
        assistant.tool_calls = vec![
            ModelToolCall {
                id: String::from("c1"),
                tool: String::from("project.read"),
                arguments: String::from("{}"),
            },
            ModelToolCall {
                id: String::from("c2"),
                tool: String::from("compute.run"),
                arguments: String::from("{}"),
            },
        ];
        conversation.messages.push(assistant);
        let mut answered = session::new_message(ChatRole::Tool, "{}");
        answered.tool_call_id = Some(String::from("c1"));
        conversation.messages.push(answered);

        assert!(repair_dangling_tool_calls(&mut conversation));
        assert_eq!(conversation.messages.len(), 3);
        assert_eq!(conversation.messages[2].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(conversation.messages[2].role, ChatRole::Tool);
        assert!(!repair_dangling_tool_calls(&mut conversation));
    }
}
