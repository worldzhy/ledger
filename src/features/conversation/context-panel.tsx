import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import type { ContextRecord, DocumentSummary } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

export function ContextPanel({ contexts, onClose }: { contexts: ContextRecord[] | null; onClose: () => void }) {
  const dict = useDictionary().conversation.context;
  const formatTime = useFormatTime();
  return (
    <div className="space-y-2 rounded-md border bg-muted/20 p-3">
      <div className="flex items-center justify-between gap-2">
        <div>
          <p className="text-xs text-muted-foreground">{dict.header}</p>
          <p className="mt-0.5 text-[10px] text-muted-foreground/70">{dict.legend}</p>
        </div>
        <Button size="sm" variant="ghost" onClick={onClose}>
          {dict.collapse}
        </Button>
      </div>
      {contexts === null && <p className="text-xs text-muted-foreground">{dict.loading}</p>}
      {contexts?.length === 0 && <p className="text-xs text-muted-foreground">{dict.empty}</p>}
      {contexts?.map((record) => (
        <div
          key={`${record.recordedAt}-${record.hash}`}
          className="space-y-1 rounded-md border bg-card px-3 py-2 text-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="outline">{record.layers}</Badge>
            <span className="font-medium">{record.endpoint}</span>
            <span className="font-mono text-muted-foreground">{record.model}</span>
            <span className="text-muted-foreground">{formatTime(record.recordedAt)}</span>
          </div>
          <div className="text-muted-foreground">
            {record.files} {dict.filesUnit} · {formatBytes(record.bytes)} · ≈{record.estimatedTokens} {dict.tokens}
            {record.tokenBudget != null && ` ${dict.budgetSuffix} ${record.tokenBudget}`}
            {record.compressedFiles > 0 && ` · ${dict.compressed} ${record.compressedFiles}`}
            {record.trimmedFiles > 0 && ` · ${dict.trimmed} ${record.trimmedFiles}`} · {dict.rulesVersion}{" "}
            {record.rulesVersion} · {dict.hashLabel} <span className="font-mono">{record.hash.slice(0, 12)}</span>
          </div>
          {record.details.length > 0 && (
            <ul className="space-y-0.5 text-muted-foreground">
              {record.details.map((detail) => (
                <li key={`${detail.path}-${detail.layers}`} className="font-mono">
                  {detail.path} · {detail.layers}
                  {detail.columns > 0 && ` · ${detail.columns} ${dict.columns} · ${detail.rows} ${dict.rows}`}
                  {detail.document && documentSummary(detail.document, dict)}
                  {detail.sampledRows > 0 &&
                    ` · ${dict.sampleRows} ${detail.sampledRows} ${dict.rows}（${detail.sampledColumns.join("，")}）`}
                  {detail.sensitiveColumns.length > 0 && ` · ${dict.sensitive}${detail.sensitiveColumns.join("，")}`}
                  {detail.estimatedTokens > 0 && ` · ≈${detail.estimatedTokens} ${dict.tokens}`}
                </li>
              ))}
            </ul>
          )}
        </div>
      ))}
    </div>
  );
}

/** Structure counts only; document text never enters the context list. */
function documentSummary(document: DocumentSummary, dict: Record<string, string>): string {
  const parts: string[] = [];
  if (document.pages != null) parts.push(`${document.pages} ${dict.pages}`);
  if (document.paragraphs != null) parts.push(`${document.paragraphs} ${dict.paragraphs}`);
  if (document.characters != null) parts.push(`${document.characters} ${dict.characters}`);
  if (document.tables) parts.push(`${document.tables} ${dict.tables}`);
  if (document.images) parts.push(`${document.images} ${dict.images}`);
  return parts.length > 0 ? ` · ${dict.documentLabel} ${parts.join(" · ")}` : "";
}
