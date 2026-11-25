import { useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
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
    <div className="space-y-2">
      {error ? (
        <ErrorNotice variant="compact" message={error} />
      ) : usage === null ? (
        <p className="text-xs text-muted-foreground">{workspace ? "正在统计快照占用…" : "请先选择一个项目。"}</p>
      ) : (
        <div className="space-y-2 text-sm">
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground">快照数量</span>
            <span>{usage.count} 个</span>
          </div>
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground">磁盘占用</span>
            <span className="font-mono text-xs">{formatBytes(usage.bytes)}</span>
          </div>
          {warned && (
            <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
              快照占用已超过 5 GiB。快照是完整副本，请清理工作区中的大文件。
            </p>
          )}
        </div>
      )}
    </div>
  );
}
