import { useEffect, useMemo, useState } from "react";
import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import type { DiffRecord, ExtractionBatchSummary, QueryRecord, TableRef } from "@/lib/generated";
import { diffStatusLabel, formatTime, tableRefLabel } from "@/lib/labels";

type DiffSource = { id: string; label: string; table: TableRef };

type Props = {
  batches: ExtractionBatchSummary[];
  diffs: DiffRecord[];
  query: QueryRecord | null;
  locked: boolean;
  disabled: boolean;
  onRun: (left: TableRef, right: TableRef, keyColumns: string[]) => void;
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
  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [keyText, setKeyText] = useState("");
  const sources = useMemo<DiffSource[]>(() => {
    const next = batches.map((batch) => ({
      id: `batch:${batch.extractionId}`,
      label: batch.extractionId,
      table: batch.table,
    }));
    if (query?.status === "succeeded" && query.resultHash) {
      next.push({
        id: `query:${query.queryId}`,
        label: `查询 ${query.queryId}`,
        table: { kind: "queryResult", queryId: query.queryId, sha256: query.resultHash },
      });
    }
    return next;
  }, [batches, query]);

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
        <CardTitle>对比</CardTitle>
        <CardDescription>选择两个批次或当前查询结果做记录级对比；留空键列时使用资源声明的主键。</CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            className="h-9 max-w-xs rounded-md border border-input bg-transparent px-3 text-sm"
            value={leftId}
            disabled={locked}
            onChange={(event) => setLeftId(event.target.value)}
          >
            <option value="">左侧输入</option>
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
            <option value="">右侧输入</option>
            {sources.map((source) => (
              <option key={source.id} value={source.id}>
                {source.label}
              </option>
            ))}
          </select>
          <Input
            className="max-w-xs"
            value={keyText}
            placeholder="键列，逗号分隔（可选）"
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
            运行对比
          </Button>
        </div>

        {diffs.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">还没有对比记录。</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">时间</th>
                  <th className="px-3 py-2 font-medium">状态</th>
                  <th className="px-3 py-2 font-medium">变化</th>
                  <th className="px-3 py-2 font-medium">输入</th>
                  <th className="px-3 py-2 font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {diffs.map((diff) => (
                  <tr key={diff.diffId} className="border-t">
                    <td className="px-3 py-2">{formatTime(diff.startedAt)}</td>
                    <td className="px-3 py-2">
                      <Badge variant={diff.status === "succeeded" ? "success" : "destructive"}>
                        {diffStatusLabel(diff.status)}
                      </Badge>
                      {diff.status === "failed" && diff.errorCode && (
                        <span className="ml-2 font-mono text-muted-foreground">{diff.errorCode}</span>
                      )}
                    </td>
                    <td className="px-3 py-2 font-mono">{countsLabel(diff)}</td>
                    <td className="px-3 py-2">
                      <div className="font-mono break-all">{tableRefLabel(diff.left)}</div>
                      <div className="font-mono break-all text-muted-foreground">→ {tableRefLabel(diff.right)}</div>
                    </td>
                    <td className="px-3 py-2">
                      <div className="flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || diff.status !== "succeeded"}
                          onClick={() => onPreview(diff.diffId)}
                        >
                          结果
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || disabled}
                          onClick={() => onDelete(diff.diffId)}
                        >
                          <Trash2 />
                          删除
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
