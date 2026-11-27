import { useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { SnapshotUsage } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

/** Snapshots are full copies; warn once the workspace crosses 5 GiB. */
const WARNING_BYTES = 5 * 1024 * 1024 * 1024;

export function SnapshotUsageCard({ workspace }: { workspace: string | null }) {
  const dict = useDictionary().run.snapshot;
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
        <p className="text-xs text-muted-foreground">{workspace ? dict.loading : dict.noWorkspace}</p>
      ) : (
        <div className="space-y-2 text-sm">
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground">{dict.countLabel}</span>
            <span>
              {usage.count}
              {dict.countUnit && ` ${dict.countUnit}`}
            </span>
          </div>
          <div className="flex items-center justify-between">
            <span className="text-muted-foreground">{dict.sizeLabel}</span>
            <span className="font-mono text-xs">{formatBytes(usage.bytes)}</span>
          </div>
          {warned && <p className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">{dict.warning}</p>}
        </div>
      )}
    </div>
  );
}
