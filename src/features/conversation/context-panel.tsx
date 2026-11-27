import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { useDictionary } from "@/i18n/locale";
import type { ContextRecord, DocumentSummary } from "@/lib/generated";
import { formatBytes, formatTime } from "@/lib/labels";

export function ContextPanel({ contexts, onClose }: { contexts: ContextRecord[] | null; onClose: () => void }) {
  const copy = useDictionary().conversation.context;
  return (
    <div className="space-y-2 rounded-md border bg-muted/20 p-3">
      <div className="flex items-center justify-between gap-2">
        <div>
          <p className="text-xs text-muted-foreground">{copy.header}</p>
          <p className="mt-0.5 text-[10px] text-muted-foreground/70">{copy.legend}</p>
        </div>
        <Button size="sm" variant="ghost" onClick={onClose}>
          {copy.collapse}
        </Button>
      </div>
      {contexts === null && <p className="text-xs text-muted-foreground">{copy.loading}</p>}
      {contexts?.length === 0 && <p className="text-xs text-muted-foreground">{copy.empty}</p>}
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
            {record.files} {copy.filesUnit} · {formatBytes(record.bytes)} · ≈{record.estimatedTokens} {copy.tokens}
            {record.tokenBudget != null && ` ${copy.budgetSuffix} ${record.tokenBudget}`}
            {record.compressedFiles > 0 && ` · ${copy.compressed} ${record.compressedFiles}`}
            {record.trimmedFiles > 0 && ` · ${copy.trimmed} ${record.trimmedFiles}`} · {copy.rulesVersion}{" "}
            {record.rulesVersion} · {copy.hashLabel} <span className="font-mono">{record.hash.slice(0, 12)}</span>
          </div>
          {record.details.length > 0 && (
            <ul className="space-y-0.5 text-muted-foreground">
              {record.details.map((detail) => (
                <li key={`${detail.path}-${detail.layers}`} className="font-mono">
                  {detail.path} · {detail.layers}
                  {detail.columns > 0 && ` · ${detail.columns} ${copy.columns} · ${detail.rows} ${copy.rows}`}
                  {detail.document && documentSummary(detail.document, copy)}
                  {detail.sampledRows > 0 &&
                    ` · ${copy.sampleRows} ${detail.sampledRows} ${copy.rows}（${detail.sampledColumns.join("，")}）`}
                  {detail.sensitiveColumns.length > 0 && ` · ${copy.sensitive}${detail.sensitiveColumns.join("，")}`}
                  {detail.estimatedTokens > 0 && ` · ≈${detail.estimatedTokens} ${copy.tokens}`}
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
function documentSummary(document: DocumentSummary, copy: Record<string, string>): string {
  const parts: string[] = [];
  if (document.pages != null) parts.push(`${document.pages} ${copy.pages}`);
  if (document.paragraphs != null) parts.push(`${document.paragraphs} ${copy.paragraphs}`);
  if (document.characters != null) parts.push(`${document.characters} ${copy.characters}`);
  if (document.tables) parts.push(`${document.tables} ${copy.tables}`);
  if (document.images) parts.push(`${document.images} ${copy.images}`);
  return parts.length > 0 ? ` · ${copy.documentLabel} ${parts.join(" · ")}` : "";
}
