import { useEffect, useState } from "react";
import { History, Loader2, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { BackupRowDto } from "@/lib/bindings";
import type { Connection } from "@/lib/generated";

/**
 * In-flow restore card: opened from the `/restore` slash command.
 *
 * One-shot: pick a backup → click Restore → the created task shows up in
 * the left-side task list → close the card. The user can also close
 * without doing anything.
 */
export function RestoreCard({ onClose }: { onClose: () => void }) {
  const dict = useDictionary().restore;
  const [rows, setRows] = useState<BackupRowDto[]>([]);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [creatingId, setCreatingId] = useState<string | null>(null);
  const [createdIds, setCreatedIds] = useState<Set<string>>(new Set());
  const [overrides, setOverrides] = useState<Record<string, string>>({});

  useEffect(() => {
    void (async () => {
      try {
        const [backups, conns] = await Promise.all([api.backupList(), api.connections()]);
        setRows(backups);
        setConnections(conns);
      } catch (caught) {
        setError(commandError(caught).message);
      } finally {
        setLoading(false);
      }
    })();
  }, []);

  async function restore(row: BackupRowDto) {
    const override = overrides[row.backupId] ?? null;
    if (!row.connectionId && !override) {
      setError(dict.connectionRequired);
      return;
    }
    setCreatingId(row.backupId);
    setError(null);
    try {
      await api.restoreCreateTask(row.backupId, override);
      setCreatedIds((prev) => new Set(prev).add(row.backupId));
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setCreatingId(null);
    }
  }

  return (
    <div className="rounded-md border bg-card/80 p-4 text-sm shadow-sm" data-testid="restore-card">
      <div className="mb-3 flex items-center justify-between">
        <h3 className="flex items-center gap-2 font-medium">
          <History className="size-4" />
          {dict.title}
        </h3>
        <button
          type="button"
          onClick={onClose}
          aria-label={dict.cardCloseAria}
          className="text-muted-foreground hover:text-foreground"
        >
          <X className="size-4" />
        </button>
      </div>

      {error && <p className="mb-2 text-xs text-destructive">{error}</p>}

      {loading ? (
        <p className="text-xs text-muted-foreground">{dict.loading}</p>
      ) : rows.length === 0 ? (
        <p className="text-xs text-muted-foreground">{dict.empty}</p>
      ) : (
        <ul className="max-h-64 space-y-2 overflow-y-auto">
          {rows.map((row) => {
            const needsOverride = !row.connectionId;
            return (
              <li
                key={row.backupId}
                className="flex items-center justify-between gap-3 rounded border bg-background/60 p-2"
              >
                <div className="min-w-0">
                  <p className="font-mono text-[11px] text-muted-foreground">{row.backupId}</p>
                  <p className="mt-0.5 text-xs">
                    <span className="font-medium">{row.targetTable}</span>
                    <span className="text-muted-foreground"> · {row.createdAt}</span>
                  </p>
                  <p className="text-[11px] text-muted-foreground">
                    {dict.connectionLabel}: {row.connectionId ?? "—"}
                  </p>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {needsOverride && (
                    <select
                      className="h-7 rounded border border-input bg-transparent px-1.5 text-[11px]"
                      value={overrides[row.backupId] ?? ""}
                      onChange={(event) =>
                        setOverrides((prev) => ({
                          ...prev,
                          [row.backupId]: event.target.value,
                        }))
                      }
                    >
                      <option value="">{dict.connectionRequired}</option>
                      {connections.map((conn) => (
                        <option key={conn.connectionId} value={conn.connectionId}>
                          {conn.label || conn.connectionId}
                        </option>
                      ))}
                    </select>
                  )}
                  {createdIds.has(row.backupId) ? (
                    <span className="text-xs text-success" data-testid="restore-created">
                      {dict.created}
                    </span>
                  ) : (
                    <Button
                      size="sm"
                      disabled={creatingId === row.backupId || (needsOverride && !overrides[row.backupId])}
                      onClick={() => void restore(row)}
                    >
                      {creatingId === row.backupId ? (
                        <Loader2 className="size-3 animate-spin" />
                      ) : null}
                      {creatingId === row.backupId ? dict.restoreRunning : dict.createButton}
                    </Button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
