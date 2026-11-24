import { useCallback, useState } from "react";

import type { AgentEvent, ApprovalRequest, ChatMessage, ToolCallRecord } from "@/lib/generated";

type StreamHandlers = {
  onMessage: (message: ChatMessage) => void;
  onToolFinished: (record: ToolCallRecord | null) => void;
  onTurnFinished: () => void;
  onFailed: (error: string | null) => void;
};

/**
 * Transcript state driven by agent events: streamed deltas, pending approvals
 * and tool records. The caller keeps message ordering and workspace refreshes.
 */
export function useAgentStream() {
  const [streaming, setStreaming] = useState<Record<string, string>>({});
  const [approvals, setApprovals] = useState<ApprovalRequest[]>([]);
  const [records, setRecords] = useState<Record<string, ToolCallRecord>>({});

  const reset = useCallback((pending: ApprovalRequest[] = []) => {
    setStreaming({});
    setApprovals(pending);
    setRecords({});
  }, []);

  /** Clears streamed text and pending approvals, keeping finished tool records. */
  const beginTurn = useCallback(() => {
    setStreaming({});
    setApprovals([]);
  }, []);

  const apply = useCallback((payload: AgentEvent, handlers: StreamHandlers) => {
    switch (payload.kind) {
      case "turnStarted":
        if (payload.messageId) {
          setStreaming((current) => ({ ...current, [payload.messageId!]: "" }));
        }
        break;
      case "delta":
        if (payload.messageId) {
          setStreaming((current) => ({
            ...current,
            [payload.messageId!]: (current[payload.messageId!] ?? "") + (payload.text ?? ""),
          }));
        }
        break;
      case "message":
        if (payload.message) {
          const message = payload.message;
          handlers.onMessage(message);
          setStreaming((current) => {
            const next = { ...current };
            delete next[message.id];
            return next;
          });
        }
        break;
      case "approval":
        if (payload.approval) {
          const request = payload.approval;
          setApprovals((current) => [...current.filter((item) => item.id !== request.id), request]);
        }
        break;
      case "toolFinished":
        if (payload.record) {
          const record = payload.record;
          setRecords((current) => ({ ...current, [record.id]: record }));
        }
        handlers.onToolFinished(payload.record);
        break;
      case "turnFinished":
        handlers.onTurnFinished();
        break;
      case "failed":
        handlers.onFailed(payload.error);
        break;
    }
  }, []);

  return { streaming, approvals, records, setApprovals, reset, beginTurn, apply };
}
