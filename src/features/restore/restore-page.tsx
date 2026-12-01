import { useEffect, useState } from "react";
import { FlaskConical, History, Loader2 } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { BackupRowDto } from "@/lib/bindings";
import type { Connection } from "@/lib/generated";

/**
 * Restore picker page (backlog #5 step 3 frontend).
 *
 * Lists every captured backup snapshot (newest first), and on click of
 * "Restore" calls `restore_create_task(backupId, connectionId?)`. When the
 * backup row already carries its source connection, we pass `null` and let
 * the backend prefill it; otherwise the user must pick a connection.
 *
 * The created task appears in the Pending tasks page for second-gate review.
 */
export function RestorePage() {
  const dict = useDictionary().restore;
  const [rows, setRows] = useState<BackupRowDto[]>([]);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [creatingId, setCreatingId] = useState<string | null>(null);
  // Per-row override: only filled in when the backup lacks a connection.
  const [overrides, setOverrides] = useState<Record<string, string>>({});

  async function reload() {
    setLoading(true);
    setError(null);
    try {
      const [backups, conns] = await Promise.all([api.backupList(), api.connections()]);
      setRows(backups);
      setConnections(conns);
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void reload();
  }, []);

  async function restore(row: BackupRowDto) {
    const override = overrides[row.backupId] ?? null;
    if (!row.connectionId && !override) {
      setError(dict.connectionRequired);
      return;
    }
    setCreatingId(row.backupId);
    setError(null);
    setNotice(null);
    try {
      await api.restoreCreateTask(row.backupId, override);
      setNotice(dict.createdNotice);
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setCreatingId(null);
    }
  }

  return (
    <div className="flex h-full flex-col overflow-auto p-6">
      <div className="mb-4 flex items-center justify-between">
        <h2 className="flex items-center gap-2 text-lg font-medium">
          <History className="size-4" />
          {dict.title}
        </h2>
        <Button size="sm" variant="outline" onClick={() => void reload()} disabled={loading}>
          {loading ? <Loader2 className="size-3 animate-spin" /> : <FlaskConical className="size-3" />}
          {dict.refresh}
        </Button>
      </div>

      {error && <p className="mb-3 text-sm text-destructive">{error}</p>}
      {notice && <p className="mb-3 text-sm text-success">{notice}</p>}

      {loading && rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{dict.loading}</p>
      ) : rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{dict.empty}</p>
      ) : (
        <ul className="space-y-3">
          {rows.map((row) => {
            const needsOverride = !row.connectionId;
            return (
              <li
                key={row.backupId}
                className="rounded-md border bg-card/60 p-4 text-sm"
                data-testid="backup-row"
              >
                <div className="flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <p className="font-mono text-xs text-muted-foreground">{row.backupId}</p>
                    <p className="mt-1">
                      <span className="text-muted-foreground">{dict.createdAtLabel}: </span>
                      <span className="font-mono">{row.finishedAt}</span>
                    </p>
                    <p>
                      <span className="text-muted-foreground">{dict.connectionLabel}: </span>
                      <span className="font-mono">{row.connectionId ?? "—"}</span>
                    </p>
                    <p>
                      <span className="text-muted-foreground">{dict.taskRunLabel}: </span>
                      <span className="font-mono">{row.taskRunId ?? "—"}</span>
                    </p>
                    <p className="mt-1 font-medium">{row.targetTable}</p>
                  </div>
                  <div className="flex shrink-0 flex-col items-end gap-2">
                    {needsOverride && (
                      <select
                        className="h-8 rounded-md border border-input bg-transparent px-2 text-xs"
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
                    <Button
                      size="sm"
                      disabled={creatingId === row.backupId || (needsOverride && !overrides[row.backupId])}
                      onClick={() => void restore(row)}
                    >
                      {creatingId === row.backupId ? (
                        <Loader2 className="size-3 animate-spin" />
                      ) : null}
                      {creatingId === row.backupId ? dict.restoreRunning : dict.restoreButton}
                    </Button>
                  </div>
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
