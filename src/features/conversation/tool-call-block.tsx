import { Wrench } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import type { ChatMessage, ToolCallRecord } from "@/lib/generated";
import { formatBytes, toolLabel, toolStatusLabel } from "@/lib/labels";

export function ToolCallBlock({ message, record }: { message: ChatMessage; record?: ToolCallRecord }) {
  const labels = useDictionary().labels;
  const dict = useDictionary().conversation.toolCall;
  const result = message.toolResult;
  return (
    <div className="rounded-md border bg-card px-3 py-2 text-sm">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <Wrench className="size-3.5" />
        <span>{toolLabel(labels, message.toolName ?? "tool")}</span>
        {result && (
          <Badge
            variant={result.status === "succeeded" ? "success" : result.status === "denied" ? "outline" : "destructive"}
          >
            {toolStatusLabel(labels, result.status)}
          </Badge>
        )}
        {record?.authorization && (
          <span>
            {record.authorization === "projectPolicy"
              ? dict.projectGrant
              : record.authorization === "runOnce"
                ? dict.runOnce
                : dict.denied}
          </span>
        )}
      </div>
      {result && (
        <div className="mt-1 space-y-1 text-xs text-muted-foreground">
          <div className="flex flex-wrap gap-3">
            {result.rowCount !== null && (
              <span>
                {result.rowCount} {dict.rows}
              </span>
            )}
            {result.statusCode !== null && <span>HTTP {result.statusCode}</span>}
            <span>
              {dict.bytesIn} {formatBytes(result.bytesIn)} · {dict.bytesOut} {formatBytes(result.bytesOut)}
            </span>
            {result.truncated && <span>{dict.truncated}</span>}
          </div>
          {result.columns.length > 0 && (
            <div className="break-words">
              {dict.columns}
              {result.columns.map((column) => `${column.name} (${column.kind})`).join("、")}
            </div>
          )}
          {result.artifactPath && <div className="break-all font-mono">{result.artifactPath}</div>}
          {result.run && (
            <div className="space-y-1 rounded-md border border-dashed px-2 py-1">
              <div className="flex flex-wrap items-center gap-3">
                <span className="font-mono">{result.run.runId}</span>
                <span>
                  {dict.exitCode} {result.run.exitCode ?? dict.exitCodeNone}
                </span>
                {result.run.timedOut && <span>{dict.timedOut}</span>}
                <span>
                  {result.run.artifacts.length} {dict.artifactCount}
                </span>
                {result.run.verificationPassed !== null ? (
                  <Badge variant={result.run.verificationPassed ? "success" : "destructive"}>
                    {result.run.verificationPassed ? dict.verificationPassed : dict.verificationFailed}
                  </Badge>
                ) : (
                  !result.run.verificationApplicable && (
                    <Badge variant="outline">{dict.verificationNotApplicable}</Badge>
                  )
                )}
              </div>
              {result.run.artifacts.length > 0 && (
                <div className="break-all font-mono">
                  {result.run.artifacts.map((artifact) => artifact.path).join("、")}
                </div>
              )}
              {result.run.stdoutTail && (
                <pre className="max-h-32 overflow-auto whitespace-pre-wrap rounded bg-muted/40 p-1 font-mono text-[11px]">
                  {result.run.stdoutTail}
                </pre>
              )}
              {result.run.stderrTail && (
                <pre className="max-h-32 overflow-auto whitespace-pre-wrap rounded bg-destructive/5 p-1 font-mono text-[11px] text-destructive">
                  {result.run.stderrTail}
                </pre>
              )}
            </div>
          )}
          {result.text && (
            <details>
              <summary className="cursor-pointer">{dict.viewContent}</summary>
              <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded bg-muted/40 p-2 font-mono text-[11px]">
                {result.text}
              </pre>
            </details>
          )}
          {result.errorMessage && <ErrorNotice variant="compact" message={result.errorMessage} />}
        </div>
      )}
    </div>
  );
}
