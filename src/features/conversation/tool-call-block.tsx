import { Wrench } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import type { ChatMessage, ToolCallRecord } from "@/lib/generated";
import { formatBytes, toolLabel, toolStatusLabel } from "@/lib/labels";

export function ToolCallBlock({
  message,
  record,
}: {
  message: ChatMessage;
  record?: ToolCallRecord;
}) {
  const result = message.toolResult;
  return (
    <div className="rounded-md border bg-card px-3 py-2 text-sm">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <Wrench className="size-3.5" />
        <span>{toolLabel(message.toolName ?? "tool")}</span>
        {result && (
          <Badge
            variant={
              result.status === "succeeded"
                ? "success"
                : result.status === "denied"
                  ? "outline"
                  : "destructive"
            }
          >
            {toolStatusLabel(result.status)}
          </Badge>
        )}
        {record?.authorization && (
          <span>
            {record.authorization === "projectPolicy"
              ? "项目永久授权"
              : record.authorization === "runOnce"
                ? "本次允许"
                : "已拒绝"}
          </span>
        )}
      </div>
      {result && (
        <div className="mt-1 space-y-1 text-xs text-muted-foreground">
          <div className="flex flex-wrap gap-3">
            {result.rowCount !== null && <span>{result.rowCount} 行</span>}
            {result.statusCode !== null && <span>HTTP {result.statusCode}</span>}
            <span>
              入 {formatBytes(result.bytesIn)} · 出 {formatBytes(result.bytesOut)}
            </span>
            {result.truncated && <span>已截断</span>}
          </div>
          {result.columns.length > 0 && (
            <div className="break-words">
              列：
              {result.columns
                .map((column) => `${column.name} (${column.kind})`)
                .join("、")}
            </div>
          )}
          {result.artifactPath && (
            <div className="break-all font-mono">{result.artifactPath}</div>
          )}
          {result.errorMessage && (
            <div className="text-destructive">{result.errorMessage}</div>
          )}
        </div>
      )}
    </div>
  );
}
