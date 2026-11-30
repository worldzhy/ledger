import { useEffect, useState } from "react";
import { FlaskConical, Loader2, ShieldCheck, ShieldAlert } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { TaskRunDto } from "@/lib/bindings";

/**
 * Standalone pending-task approval page (2026-12-01 spec).
 *
 * Lists deliverable task_runs awaiting confirmation, lets the user preview
 * the frozen DAG write-back, edit the plan details, and click execute — the
 * DAG executor then runs the second gate → execute → reconciliation.
 *
 * This replaces the conversation-flow approval card for write-backs.
 */
export function PendingTasksPage() {
  const dict = useDictionary().pendingTasks;
  const [rows, setRows] = useState<TaskRunDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [executingId, setExecutingId] = useState<string | null>(null);

  async function reload() {
    setLoading(true);
    setError(null);
    try {
      setRows(await api.taskRunListPending());
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void reload();
  }, []);

  async function execute(taskRun: TaskRunDto) {
    if (!taskRun.taskId) return;
    setExecutingId(taskRun.taskRunId);
    setError(null);
    try {
      await api.taskRunStart(taskRun.taskId);
      await reload();
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setExecutingId(null);
    }
  }

  return (
    <div className="flex h-full flex-col overflow-auto p-6">
      <div className="mb-4 flex items-center justify-between">
        <h2 className="text-lg font-medium">{dict.title}</h2>
        <Button size="sm" variant="outline" onClick={() => void reload()} disabled={loading}>
          {loading ? <Loader2 className="size-3 animate-spin" /> : <FlaskConical className="size-3" />}
          {dict.refresh}
        </Button>
      </div>

      {error && <p className="mb-3 text-sm text-destructive">{error}</p>}

      {loading && rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{dict.loading}</p>
      ) : rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{dict.empty}</p>
      ) : (
        <ul className="space-y-3">
          {rows.map((row) => (
            <li
              key={row.taskRunId}
              className="rounded-md border bg-card/60 p-4 text-sm"
              data-testid="pending-task-run"
            >
              <div className="flex items-center justify-between gap-3">
                <div className="min-w-0">
                  <p className="font-mono text-xs text-muted-foreground">{row.taskRunId}</p>
                  <p className="mt-1">
                    <span className="text-muted-foreground">{dict.taskIdLabel}: </span>
                    <span className="font-mono">{row.taskId ?? "—"}</span>
                  </p>
                  <p>
                    <span className="text-muted-foreground">{dict.dagLabel}: </span>
                    <span className="font-mono">{row.sourceDagId ?? "—"}</span>
                  </p>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <StatusBadge status={row.status} />
                  <Button
                    size="sm"
                    disabled={executingId === row.taskRunId}
                    onClick={() => void execute(row)}
                  >
                    {executingId === row.taskRunId ? (
                      <Loader2 className="size-3 animate-spin" />
                    ) : (
                      <ShieldCheck className="size-3" />
                    )}
                    {dict.execute}
                  </Button>
                </div>
              </div>
              {row.errorCode && (
                <p className="mt-2 text-xs text-destructive">{row.errorCode}</p>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function StatusBadge({ status }: { status: string }) {
  const dict = useDictionary().pendingTasks;
  const tone =
    status === "completed"
      ? "border-success/50 bg-success/10 text-success"
      : status === "failed"
        ? "border-destructive/50 bg-destructive/10 text-destructive"
        : "border-border bg-muted/30 text-muted-foreground";
  const Icon = status === "completed" ? ShieldCheck : status === "failed" ? ShieldAlert : Loader2;
  return (
    <span className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-xs ${tone}`}>
      <Icon className="size-3" />
      {dict.status[status as keyof typeof dict.status] ?? status}
    </span>
  );
}
