import { FolderOpen } from "lucide-react";

import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import type { AppSnapshot } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

export function WorkspaceCard({
  snapshot,
  disabled,
  onPick,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onPick: () => void;
}) {
  const summary = snapshot.workspaceSummary;
  return (
    <Card>
      <CardHeader>
        <div className="space-y-1">
          <CardTitle>工作区</CardTitle>
          <CardDescription>
            工作区是容器唯一挂载点，运行记录写入 .ledger/runs。
          </CardDescription>
        </div>
      </CardHeader>
      <CardContent className="flex flex-wrap items-end justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="break-all font-mono text-sm">
            {snapshot.workspace ?? "尚未选择目录"}
          </div>
          {summary && (
            <p className="text-xs text-muted-foreground">
              {summary.fileCount} 个文件 · {formatBytes(summary.totalBytes)}
            </p>
          )}
        </div>
        <Button
          variant="outline"
          size="sm"
          onClick={onPick}
          disabled={disabled}
        >
          <FolderOpen />
          选择目录
        </Button>
      </CardContent>
    </Card>
  );
}
