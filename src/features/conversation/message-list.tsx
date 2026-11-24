import type { RefObject } from "react";
import { Loader2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import type {
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ConversationSession,
  ToolCallRecord,
} from "@/lib/generated";
import { roleLabel, toolLabel } from "@/lib/labels";

import { ApprovalCard } from "./approval-card";
import { ToolCallBlock } from "./tool-call-block";

export function MessageList({
  active,
  streaming,
  approvals,
  records,
  bottom,
  disabled,
  onDecide,
}: {
  active: ConversationSession | null;
  streaming: Record<string, string>;
  approvals: ApprovalRequest[];
  records: Record<string, ToolCallRecord>;
  bottom: RefObject<HTMLDivElement | null>;
  disabled: boolean;
  onDecide: (id: string, action: ApprovalAction) => void;
}) {
  return (
    <div className="max-h-[calc(100vh-380px)] min-h-[320px] space-y-3 overflow-y-auto rounded-md border bg-muted/20 p-3">
      {!active && (
        <p className="text-sm text-muted-foreground">
          新建会话后，用自然语言描述你想完成的数据工作。
        </p>
      )}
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
            <span>模型</span>
            <Loader2 className="size-3 animate-spin" />
          </div>
          <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">
            {text || "…"}
          </div>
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
      <div ref={bottom} />
    </div>
  );
}

function MessageBubble({
  message,
  record,
}: {
  message: ChatMessage;
  record?: ToolCallRecord;
}) {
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
      <div className="rounded-md border border-dashed px-3 py-2 text-xs text-muted-foreground">
        {message.content}
      </div>
    );
  }

  return (
    <div className="space-y-1">
      <div className="text-xs text-muted-foreground">
        {roleLabel(message.role)}
      </div>
      <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">
        {message.content || "（无文本输出）"}
      </div>
      {message.toolCalls.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {message.toolCalls.map((call) => (
            <Badge key={call.id} variant="outline">
              {toolLabel(call.tool)}
            </Badge>
          ))}
        </div>
      )}
    </div>
  );
}
