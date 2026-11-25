import { useEffect, useState } from "react";

import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { api, errorMessage } from "@/lib/api";
import type { SnapshotUsage } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

/** Snapshots are full copies; warn once the workspace crosses 5 GiB. */
const WARNING_BYTES = 5 * 1024 * 1024 * 1024;

export function SnapshotUsageCard({ workspace }: { workspace: string | null }) {
  const [usage, setUsage] = useState<SnapshotUsage | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!workspace) {
      setUsage(null);
      return;
    }
    void (async () => {
      try {
        const next = await api.snapshotUsage();
        if (!cancelled) {
          setUsage(next);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [workspace]);

  const warned = usage !== null && usage.bytes > WARNING_BYTES;

  return (
    <Card>
      <CardHeader>
        <CardTitle>工作区快照</CardTitle>
        <CardDescription>每次运行前完整复制工作区，仅保留最近 20 次，更早的自动清理。</CardDescription>
      </CardHeader>
      <CardContent className="space-y-2 text-sm">
        {error ? (
          <p className="text-xs text-destructive">{error}</p>
        ) : usage === null ? (
          <p className="text-xs text-muted-foreground">{workspace ? "正在统计快照占用…" : "请先选择一个项目。"}</p>
        ) : (
          <>
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">快照数量</span>
              <span>{usage.count} 个</span>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">磁盘占用</span>
              <span className="font-mono text-xs">{formatBytes(usage.bytes)}</span>
            </div>
            {warned && (
              <p className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive">
                快照占用已超过 5 GiB。快照是完整副本，请清理工作区中的大文件。
              </p>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}
