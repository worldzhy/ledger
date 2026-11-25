import { useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import type { ExtractionBatchSummary, QueryAttempt, QueryInput } from "@/lib/generated";
import { formatBytes, formatTime } from "@/lib/labels";

type Props = {
  batches: ExtractionBatchSummary[];
  attempt: QueryAttempt | null;
  locked: boolean;
  disabled: boolean;
  onRun: (sql: string, inputs: QueryInput[]) => void;
};

export function QueryPanel({ batches, attempt, locked, disabled, onRun }: Props) {
  const [aliases, setAliases] = useState<Record<string, string>>({});
  const [sql, setSql] = useState("SELECT * FROM input1\nLIMIT 100");

  useEffect(() => {
    setAliases((current) => {
      const next = Object.fromEntries(
        Object.entries(current).filter(([id]) => batches.some((batch) => batch.extractionId === id)),
      );
      if (Object.keys(next).length === 0) {
        const first = batches.find((batch) => batch.status === "committed");
        if (first) {
          next[first.extractionId] = "input1";
        }
      }
      return next;
    });
  }, [batches]);

  const inputs = batches.flatMap((batch) => {
    const alias = aliases[batch.extractionId]?.trim();
    return batch.status === "committed" && alias ? [{ alias, table: batch.table }] : [];
  });

  const toggleInput = (extractionId: string, checked: boolean) => {
    setAliases((current) => {
      const next = { ...current };
      if (!checked) {
        delete next[extractionId];
        return next;
      }
      const used = new Set(Object.values(next));
      let index = 1;
      while (used.has(`input${index}`)) {
        index += 1;
      }
      next[extractionId] = `input${index}`;
      return next;
    });
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>本地 SQL</CardTitle>
        <CardDescription>为当前批次设置别名，运行单条只读 SELECT / WITH；结果可直接预览和对比。</CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {batches.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">没有可用的查询输入。</p>
        ) : (
          <div className="divide-y rounded-md border">
            {batches.map((batch) => {
              const selected = aliases[batch.extractionId] !== undefined;
              return (
                <div key={batch.extractionId} className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs">
                  <input
                    type="checkbox"
                    checked={selected}
                    disabled={locked || batch.status !== "committed"}
                    onChange={(event) => toggleInput(batch.extractionId, event.target.checked)}
                  />
                  <span className="min-w-0 flex-1 font-mono break-all">
                    {batch.resource} · {batch.extractionId}
                  </span>
                  {selected && (
                    <Input
                      className="h-8 w-36 font-mono text-xs"
                      value={aliases[batch.extractionId]}
                      disabled={locked}
                      aria-label={`${batch.extractionId} 的查询别名`}
                      spellCheck={false}
                      onChange={(event) =>
                        setAliases((current) => ({
                          ...current,
                          [batch.extractionId]: event.target.value,
                        }))
                      }
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}

        <Textarea
          className="min-h-32"
          value={sql}
          disabled={locked}
          aria-label="本地 SQL"
          spellCheck={false}
          onChange={(event) => setSql(event.target.value)}
        />
        <div className="flex items-center justify-between gap-3">
          <p className="text-xs text-muted-foreground">默认最多返回 10,000 行，支持 Join、Order By 和聚合。</p>
          <Button
            size="sm"
            variant="outline"
            disabled={locked || disabled || !sql.trim() || inputs.length === 0}
            onClick={() => onRun(sql, inputs)}
          >
            运行查询
          </Button>
        </div>

        {attempt && (
          <div className="space-y-2 rounded-md border p-3 text-xs">
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={attempt.record.status === "succeeded" ? "success" : "destructive"}>
                {attempt.record.status === "succeeded" ? "成功" : "失败"}
              </Badge>
              <span className="font-mono break-all">{attempt.record.queryId}</span>
              <span className="text-muted-foreground">{formatTime(attempt.record.startedAt)}</span>
            </div>
            {attempt.record.status === "succeeded" ? (
              <p className="text-muted-foreground">
                {(attempt.record.rowCount ?? 0).toLocaleString("zh-CN")} 行 · {formatBytes(attempt.record.bytes ?? 0)}
              </p>
            ) : (
              <p className="font-mono text-destructive">{attempt.record.errorCode ?? "UNKNOWN"}</p>
            )}
          </div>
        )}
      </CardContent>
    </Card>
  );
}
