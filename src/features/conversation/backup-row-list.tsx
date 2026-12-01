import { useEffect, useState, type ReactNode } from "react";

import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { BackupRowDto } from "@/lib/bindings";
import type { Connection } from "@/lib/generated";

/**
 * Shared backup-snapshot list with per-row connection override.
 *
 * Loads backups + connections once and renders rows (id / target table /
 * created at / connection). Rows lacking a connection get an override
 * dropdown. The parent supplies optional per-row content (buttons,
 * selection state) via `renderAction`.
 *
 * Used by the restore card (per-row restore button) and the guided create
 * card (single row selection).
 */
export function BackupRowList({
  overrides,
  onOverride,
  onRowClick,
  selectedBackupId,
  renderAction,
}: {
  overrides: Record<string, string>;
  onOverride: (backupId: string, connectionId: string) => void;
  /** Optional: clicking a row body selects it (guided create card). */
  onRowClick?: (row: BackupRowDto) => void;
  /** Optional: currently selected backup id for highlight styling. */
  selectedBackupId?: string;
  /** Optional per-row trailing content (restore buttons, etc.). */
  renderAction?: (row: BackupRowDto, override: string | null) => ReactNode;
}) {
  const dict = useDictionary().restore;
  const [rows, setRows] = useState<BackupRowDto[]>([]);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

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

  if (error) {
    return <p className="text-xs text-destructive">{error}</p>;
  }
  if (loading) {
    return <p className="text-xs text-muted-foreground">{dict.loading}</p>;
  }
  if (rows.length === 0) {
    return <p className="text-xs text-muted-foreground">{dict.empty}</p>;
  }

  return (
    <ul className="max-h-64 space-y-2 overflow-y-auto">
      {rows.map((row) => {
        const needsOverride = !row.connectionId;
        const override = overrides[row.backupId] ?? null;
        const selected = selectedBackupId === row.backupId;
        const body = (
          <div className="min-w-0 text-left">
            <p className="font-mono text-[11px] text-muted-foreground">{row.backupId}</p>
            <p className="mt-0.5 text-xs">
              <span className="font-medium">{row.targetTable}</span>
              <span className="text-muted-foreground"> · {row.finishedAt}</span>
            </p>
            <p className="text-[11px] text-muted-foreground">
              {dict.connectionLabel}: {row.connectionId ?? "—"}
            </p>
          </div>
        );
        return (
          <li
            key={row.backupId}
            className={`flex items-center justify-between gap-3 rounded border p-2 ${
              selected ? "border-primary/60 bg-primary/5" : "border-border bg-background/60"
            }`}
          >
            {onRowClick ? (
              <button
                type="button"
                disabled={needsOverride && !override}
                onClick={() => onRowClick(row)}
                className="min-w-0 text-left disabled:cursor-not-allowed disabled:opacity-60"
              >
                {body}
              </button>
            ) : (
              body
            )}
            <div className="flex shrink-0 items-center gap-2">
              {needsOverride && (
                <select
                  className="h-7 rounded border border-input bg-transparent px-1.5 text-[11px]"
                  value={override ?? ""}
                  onChange={(event) => onOverride(row.backupId, event.target.value)}
                >
                  <option value="">{dict.connectionRequired}</option>
                  {connections.map((conn) => (
                    <option key={conn.connectionId} value={conn.connectionId}>
                      {conn.label || conn.connectionId}
                    </option>
                  ))}
                </select>
              )}
              {renderAction?.(row, override)}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
