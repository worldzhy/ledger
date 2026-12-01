import { useState } from "react";
import { History, Loader2, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { BackupRowDto } from "@/lib/bindings";

import { BackupRowList } from "./backup-row-list";

/**
 * In-flow restore card: pick a backup → click Restore → the created task
 * shows up in the left-side task list → close the card. The user can also
 * close without doing anything.
 */
export function RestoreCard({ onClose }: { onClose: () => void }) {
  const dict = useDictionary().restore;
  const [creatingId, setCreatingId] = useState<string | null>(null);
  const [createdIds, setCreatedIds] = useState<Set<string>>(new Set());
  const [overrides, setOverrides] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);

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

      <BackupRowList
        overrides={overrides}
        onOverride={(backupId, connectionId) => setOverrides((prev) => ({ ...prev, [backupId]: connectionId }))}
        renderAction={(row, override) =>
          createdIds.has(row.backupId) ? (
            <span className="text-xs text-success" data-testid="restore-created">
              {dict.created}
            </span>
          ) : (
            <Button
              size="sm"
              disabled={creatingId === row.backupId || (!row.connectionId && !override)}
              onClick={() => void restore(row)}
            >
              {creatingId === row.backupId ? <Loader2 className="size-3 animate-spin" /> : null}
              {creatingId === row.backupId ? dict.restoreRunning : dict.createButton}
            </Button>
          )
        }
      />
    </div>
  );
}
