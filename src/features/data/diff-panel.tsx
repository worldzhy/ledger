import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import type { DiffRecord, ExtractionBatchSummary } from "@/lib/generated";
import { diffStatusLabel, formatTime, tableRefLabel } from "@/lib/labels";

type Props = {
  batches: ExtractionBatchSummary[];
  diffs: DiffRecord[];
  locked: boolean;
  disabled: boolean;
  onRun: (left: ExtractionBatchSummary, right: ExtractionBatchSummary, keyColumns: string[]) => void;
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

export function DiffPanel({ batches, diffs, locked, disabled, onRun, onPreview, onDelete }: Props) {
  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [keyText, setKeyText] = useState("");

  useEffect(() => {
    setLeftId((current) =>
      batches.some((batch) => batch.extractionId === current) ? current : (batches[1]?.extractionId ?? ""),
    );
    setRightId((current) =>
      batches.some((batch) => batch.extractionId === current) ? current : (batches[0]?.extractionId ?? ""),
    );
  }, [batches]);

  const left = batches.find((batch) => batch.extractionId === leftId);
  const right = batches.find((batch) => batch.extractionId === rightId);
  const keyColumns = keyText
    .split(",")
    .map((column) => column.trim())
    .filter((column) => column.length > 0);

  const runnable = Boolean(left && right && left.extractionId !== right.extractionId);

  return (
    <Card>
      <CardHeader>
        <CardTitle>对比</CardTitle>
        <CardDescription>选择两个批次做记录级对比；留空键列时使用资源声明的主键。</CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            className="h-9 max-w-xs rounded-md border border-input bg-transparent px-3 text-sm"
            value={leftId}
            disabled={locked}
            onChange={(event) => setLeftId(event.target.value)}
          >
            <option value="">左侧批次</option>
            {batches.map((batch) => (
              <option key={batch.extractionId} value={batch.extractionId}>
                {batch.extractionId}
              </option>
            ))}
          </select>
          <select
            className="h-9 max-w-xs rounded-md border border-input bg-transparent px-3 text-sm"
            value={rightId}
            disabled={locked}
            onChange={(event) => setRightId(event.target.value)}
          >
            <option value="">右侧批次</option>
            {batches.map((batch) => (
              <option key={batch.extractionId} value={batch.extractionId}>
                {batch.extractionId}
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
                onRun(left, right, keyColumns);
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
