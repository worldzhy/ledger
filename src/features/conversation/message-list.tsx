import type { RefObject } from "react";
import { Loader2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { useDictionary } from "@/i18n/locale";
import type {
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ConversationSession,
  ToolCallRecord,
} from "@/lib/generated";
import { roleLabel, toolLabel } from "@/lib/labels";

import { ApprovalCard } from "./approval-card";
import { RestoreCard } from "./restore-card";
import { ToolCallBlock } from "./tool-call-block";

export function MessageList({
  active,
  streaming,
  approvals,
  records,
  bottom,
  disabled,
  restoreCardOpen,
  onCloseRestoreCard,
  onDecide,
}: {
  active: ConversationSession | null;
  streaming: Record<string, string>;
  approvals: ApprovalRequest[];
  records: Record<string, ToolCallRecord>;
  bottom: RefObject<HTMLDivElement | null>;
  disabled: boolean;
  restoreCardOpen: boolean;
  onCloseRestoreCard: () => void;
  onDecide: (id: string, action: ApprovalAction) => void;
}) {
  const dict = useDictionary().conversation;
  return (
    <div className="space-y-3">
      {!active && <p className="text-sm text-muted-foreground">{dict.emptySession}</p>}
      {active?.messages.map((message) => (
        <MessageBubble
          key={message.id}
          message={message}
          record={message.toolCallId ? records[message.toolCallId] : undefined}
        />
      ))}
      {Object.entries(streaming).map(([messageId, text]) => (
        <div key={messageId} className="space-y-1">
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <span>{dict.streamingRole}</span>
            <Loader2 className="size-3 animate-spin" />
          </div>
          <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">{text || "…"}</div>
        </div>
      ))}
      {approvals.map((request) => (
        <ApprovalCard
          key={request.id}
          request={request}
          disabled={disabled}
          onDecide={(action) => onDecide(request.id, action)}
        />
      ))}
      {restoreCardOpen && <RestoreCard onClose={onCloseRestoreCard} />}
      <div ref={bottom} />
    </div>
  );
}

function MessageBubble({ message, record }: { message: ChatMessage; record?: ToolCallRecord }) {
  const labels = useDictionary().labels;
  const dict = useDictionary().conversation;
  if (message.role === "user") {
    return (
      <div className="flex justify-end">
        <div className="max-w-[85%] whitespace-pre-wrap rounded-md bg-primary px-3 py-2 text-sm text-primary-foreground">
          {message.content}
        </div>
      </div>
    );
  }

  if (message.role === "tool") {
    return <ToolCallBlock message={message} record={record} />;
  }

  if (message.role === "system") {
    return (
      <div className="rounded-md border border-dashed px-3 py-2 text-xs text-muted-foreground">{message.content}</div>
    );
  }

  return (
    <div className="space-y-1">
      <div className="text-xs text-muted-foreground">{roleLabel(labels, message.role)}</div>
      <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">
        {message.content || dict.emptyAssistantContent}
      </div>
      {message.toolCalls.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {message.toolCalls.map((call) => (
            <Badge key={call.id} variant="outline">
              {toolLabel(labels, call.tool)}
            </Badge>
          ))}
        </div>
      )}
    </div>
  );
}
