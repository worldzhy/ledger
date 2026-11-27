import { useState } from "react";

import { CheckCircle2, XCircle } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary, useLocale } from "@/i18n/locale";
import type { ExtractionBatchSummary, QueryAttempt, QueryInput } from "@/lib/generated";

export type SqlSectionProps = {
  batches: ExtractionBatchSummary[];
  queryAttempt: QueryAttempt | null;
  busy: boolean;
  onRunQuery: (sql: string, inputs: QueryInput[]) => void;
  onPreviewQuery: () => void;
};

export function SqlSection({ batches, queryAttempt, busy, onRunQuery, onPreviewQuery }: SqlSectionProps) {
  const dict = useDictionary().conversation.sidebar.sql;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  const [sql, setSql] = useState("SELECT * FROM input1 LIMIT 100");
  const [aliases, setAliases] = useState<Record<string, string>>({});

  const committed = batches.filter((b) => b.status === "committed");
  const inputs = committed
    .filter((b) => aliases[b.extractionId])
    .map((b) => ({ alias: aliases[b.extractionId]!.trim(), table: b.table }));

  const toggleBatch = (extractionId: string, checked: boolean) => {
    setAliases((current) => {
      const next = { ...current };
      if (!checked) {
        delete next[extractionId];
        return next;
      }
      const used = new Set(Object.values(next));
      let i = 1;
      while (used.has(`input${i}`)) i += 1;
      next[extractionId] = `input${i}`;
      return next;
    });
  };

  const runDisabled = busy || !sql.trim() || inputs.length === 0;

  return (
    <div className="space-y-3">
      {committed.length === 0 ? (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noBatches}</p>
      ) : (
        <>
          <div className="space-y-1">
            <p className="text-[10px] text-muted-foreground">{dict.inputHint}</p>
            {committed.map((batch) => {
              const selected = aliases[batch.extractionId] !== undefined;
              return (
                <div key={batch.extractionId} className="flex items-center gap-1 text-[11px]">
                  <input
                    type="checkbox"
                    checked={selected}
                    disabled={busy}
                    onChange={(e) => toggleBatch(batch.extractionId, e.target.checked)}
                  />
                  <span className="flex-1 truncate font-mono">{batch.resource}</span>
                  {selected && (
                    <input
                      className="h-6 w-20 rounded border border-input bg-transparent px-1 text-[10px] font-mono"
                      value={aliases[batch.extractionId]}
                      onChange={(e) => setAliases((current) => ({ ...current, [batch.extractionId]: e.target.value }))}
                    />
                  )}
                </div>
              );
            })}
          </div>
          <Textarea
            className="min-h-20 text-[11px] font-mono"
            value={sql}
            placeholder="SELECT * FROM input1 LIMIT 100"
            disabled={busy}
            spellCheck={false}
            onChange={(e) => setSql(e.target.value)}
          />
          <Button
            size="sm"
            variant="outline"
            className="h-7 w-full text-xs"
            disabled={runDisabled}
            onClick={() => onRunQuery(sql, inputs)}
          >
            {dict.run}
          </Button>
        </>
      )}

      {queryAttempt && (
        <button
          type="button"
          className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:opacity-50"
          disabled={busy || queryAttempt.record.status !== "succeeded"}
          onClick={onPreviewQuery}
        >
          <span className="flex items-center gap-1.5">
            {queryAttempt.record.status === "succeeded" ? (
              <CheckCircle2 className="size-3.5 shrink-0 text-success" />
            ) : (
              <XCircle className="size-3.5 shrink-0 text-destructive" />
            )}
            <span className="truncate font-mono text-[10px]">{queryAttempt.record.queryId}</span>
          </span>
          <span className="block text-[10px] text-muted-foreground">
            {queryAttempt.record.status === "succeeded"
              ? `${queryAttempt.record.rowCount?.toLocaleString(localeTag) ?? "?"} ${dict.rowsSuffix}`
              : (queryAttempt.record.errorCode ?? dict.failed)}
          </span>
        </button>
      )}
    </div>
  );
}
