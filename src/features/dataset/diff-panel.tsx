import { useEffect, useMemo, useState } from "react";
import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import type { DiffRecord, ExtractionBatchSummary, DatasetRef, TransformRecord } from "@/lib/generated";
import { diffStatusLabel, tableRefLabel } from "@/lib/labels";

type DiffSource = { id: string; label: string; table: DatasetRef };

type Props = {
  batches: ExtractionBatchSummary[];
  diffs: DiffRecord[];
  query: TransformRecord | null;
  locked: boolean;
  disabled: boolean;
  onRun: (left: DatasetRef, right: DatasetRef, keyColumns: string[]) => void;
  onPreview: (diffId: string) => void;
  onDelete: (diffId: string) => void;
};

function countsLabel(diff: DiffRecord): string {
  if (!diff.counts) {
    return "—";
  }
  const { added, removed, changed, unchanged } = diff.counts;
  return `+${added} −${removed} ~${changed} =${unchanged}`;
}

export function DiffPanel({ batches, diffs, query, locked, disabled, onRun, onPreview, onDelete }: Props) {
  const labels = useDictionary().labels;
  const dict = useDictionary().dataset.diff;
  const formatTime = useFormatTime();
  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [keyText, setKeyText] = useState("");
  const sources = useMemo<DiffSource[]>(() => {
    const next = batches.map((batch) => ({
      id: `batch:${batch.extractionId}`,
      label: batch.extractionId,
      table: batch.table,
    }));
    if (query?.status === "succeeded" && query.semanticHash) {
      next.push({
        id: `query:${query.transformId}`,
        label: `${dict.queryLabel} ${query.transformId}`,
        table: {
          kind: "transformResult",
          transformId: query.transformId,
          semanticHash: query.semanticHash,
        },
      });
    }
    return next;
  }, [batches, query, dict]);

  useEffect(() => {
    setLeftId((current) => (sources.some((source) => source.id === current) ? current : (sources[1]?.id ?? "")));
    setRightId((current) => (sources.some((source) => source.id === current) ? current : (sources[0]?.id ?? "")));
  }, [sources]);

  const left = sources.find((source) => source.id === leftId);
  const right = sources.find((source) => source.id === rightId);
  const keyColumns = keyText
    .split(",")
    .map((column) => column.trim())
    .filter((column) => column.length > 0);

  const runnable = Boolean(left && right && left.id !== right.id);

  return (
    <Card>
      <CardHeader>
        <CardTitle>{dict.title}</CardTitle>
        <CardDescription>{dict.description}</CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            className="h-9 max-w-xs rounded-md border border-input bg-transparent px-3 text-sm"
            value={leftId}
            disabled={locked}
            onChange={(event) => setLeftId(event.target.value)}
          >
            <option value="">{dict.leftPlaceholder}</option>
            {sources.map((source) => (
              <option key={source.id} value={source.id}>
                {source.label}
              </option>
            ))}
          </select>
          <select
            className="h-9 max-w-xs rounded-md border border-input bg-transparent px-3 text-sm"
            value={rightId}
            disabled={locked}
            onChange={(event) => setRightId(event.target.value)}
          >
            <option value="">{dict.rightPlaceholder}</option>
            {sources.map((source) => (
              <option key={source.id} value={source.id}>
                {source.label}
              </option>
            ))}
          </select>
          <Input
            className="max-w-xs"
            value={keyText}
            placeholder={dict.keyPlaceholder}
            disabled={locked}
            spellCheck={false}
            onChange={(event) => setKeyText(event.target.value)}
          />
          <Button
            size="sm"
            variant="outline"
            disabled={locked || disabled || !runnable}
            onClick={() => {
              if (left && right) {
                onRun(left.table, right.table, keyColumns);
              }
            }}
          >
            {dict.run}
          </Button>
        </div>

        {diffs.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.empty}</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">{dict.columnTime}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnStatus}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnChanges}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnInputs}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnActions}</th>
                </tr>
              </thead>
              <tbody>
                {diffs.map((diff) => (
                  <tr key={diff.diffId} className="border-t">
                    <td className="px-3 py-2">{formatTime(diff.startedAt)}</td>
                    <td className="px-3 py-2">
                      <Badge variant={diff.status === "succeeded" ? "success" : "destructive"}>
                        {diffStatusLabel(labels, diff.status)}
                      </Badge>
                      {diff.status === "failed" && diff.errorCode && (
                        <span className="ml-2 font-mono text-muted-foreground">{diff.errorCode}</span>
                      )}
                    </td>
                    <td className="px-3 py-2 font-mono">{countsLabel(diff)}</td>
                    <td className="px-3 py-2">
                      <div className="font-mono break-all">{tableRefLabel(labels, diff.left)}</div>
                      <div className="font-mono break-all text-muted-foreground">
                        → {tableRefLabel(labels, diff.right)}
                      </div>
                    </td>
                    <td className="px-3 py-2">
                      <div className="flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || diff.status !== "succeeded"}
                          onClick={() => onPreview(diff.diffId)}
                        >
                          {dict.result}
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || disabled}
                          onClick={() => onDelete(diff.diffId)}
                        >
                          <Trash2 />
                          {dict.delete}
                        </Button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
