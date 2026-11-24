import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import type { ExtractionBatchSummary } from "@/lib/generated";
import { extractionStatusLabel, formatBytes, formatTime, writeModeLabel } from "@/lib/labels";

type Props = {
  batches: ExtractionBatchSummary[];
  selectedResource: string | null;
  locked: boolean;
  disabled: boolean;
  onExtract: () => void;
  onPreview: (batch: ExtractionBatchSummary) => void;
  onDelete: (batch: ExtractionBatchSummary) => void;
};

export function BatchPanel({ batches, selectedResource, locked, disabled, onExtract, onPreview, onDelete }: Props) {
  return (
    <Card>
      <CardHeader className="flex-row items-start justify-between gap-3">
        <div className="space-y-1">
          <CardTitle>批次</CardTitle>
          <CardDescription>
            {selectedResource
              ? `${selectedResource} · ${batches.length} 个批次`
              : `全部资源 · ${batches.length} 个批次`}
          </CardDescription>
        </div>
        <Button size="sm" variant="outline" disabled={locked || disabled || !selectedResource} onClick={onExtract}>
          抽取当前资源
        </Button>
      </CardHeader>
      <CardContent className="space-y-2">
        {!selectedResource && <p className="text-xs text-muted-foreground">在目录中选择一个资源后才能抽取。</p>}
        {batches.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">还没有可见的批次。</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">批次</th>
                  <th className="px-3 py-2 font-medium">状态</th>
                  <th className="px-3 py-2 font-medium">行数</th>
                  <th className="px-3 py-2 font-medium">大小</th>
                  <th className="px-3 py-2 font-medium">写模式</th>
                  <th className="px-3 py-2 font-medium">开始时间</th>
                  <th className="px-3 py-2 font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {batches.map((batch) => (
                  <tr key={batch.extractionId} className="border-t">
                    <td className="px-3 py-2 font-mono break-all">{batch.extractionId}</td>
                    <td className="px-3 py-2">
                      <Badge variant={batch.status === "committed" ? "success" : "destructive"}>
                        {extractionStatusLabel(batch.status)}
                      </Badge>
                    </td>
                    <td className="px-3 py-2">{batch.rowCount.toLocaleString("zh-CN")}</td>
                    <td className="px-3 py-2">{formatBytes(batch.bytes)}</td>
                    <td className="px-3 py-2">{writeModeLabel(batch.writeMode)}</td>
                    <td className="px-3 py-2">{formatTime(batch.startedAt)}</td>
                    <td className="px-3 py-2">
                      <div className="flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || batch.status !== "committed"}
                          onClick={() => onPreview(batch)}
                        >
                          预览
                        </Button>
                        <Button size="sm" variant="ghost" disabled={locked || disabled} onClick={() => onDelete(batch)}>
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
