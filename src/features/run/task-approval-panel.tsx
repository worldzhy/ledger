import { useCallback, useEffect, useState } from "react";
import { FlaskConical, Loader2, Play, ShieldCheck, X } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskRunDto } from "@/lib/bindings";

/**
 * Approval surface for one finalized task's write-back.
 *
 * The preview pass runs the DAG's producers once and pins their outputs on an
 * `awaiting_confirmation` task_run, so the later execute reuses exactly the
 * rows that were measured. This panel shows that measured row impact and
 * drives execute / cancel against the same row.
 */
export function TaskApprovalPanel({
  taskId,
  refreshKey,
  disabled,
  onDone,
}: {
  taskId: string;
  refreshKey?: number;
  disabled: boolean;
  onDone: () => void;
}) {
  const dict = useDictionary().run.taskApproval;
  const strategyDict = useDictionary().run.tasks;
  const [run, setRun] = useState<TaskRunDto | null>(null);
  const [latest, setLatest] = useState<TaskRunDto | null>(null);
  const [busy, setBusy] = useState<"preview" | "execute" | "cancel" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [pending, runs] = await Promise.all([
      api.taskRunListPending(),
      api.listTaskRunsByTask(taskId),
    ]);
    setRun(pending.find((row) => row.taskId === taskId) ?? null);
    // The history is newest-first; the first deliverable row is the last run.
    setLatest(runs.find((row) => row.phase === "deliverable") ?? null);
  }, [taskId]);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    void (async () => {
      try {
        await load();
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [load, refreshKey]);

  async function preview() {
    setBusy("preview");
    setError(null);
    try {
      await api.taskRunPreview(taskId, null);
      await load();
      onDone();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  async function execute() {
    setBusy("execute");
    setError(null);
    try {
      await api.taskRunStart(taskId);
      await load();
      onDone();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  async function cancel() {
    if (!run) {
      return;
    }
    setBusy("cancel");
    setError(null);
    try {
      await api.taskRunCancel(run.taskRunId);
      await load();
      onDone();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  const impact = run?.approvedRowImpact ?? null;
  const plan = run?.plan ?? null;

  return (
    <div className="mt-2 space-y-2 rounded-md border border-border bg-background/60 p-2.5">
      {error && <ErrorNotice variant="compact" message={error} />}

      <div className="flex items-center gap-2 text-[11px] font-medium text-foreground">
        <ShieldCheck className="size-3.5" />
        <span>{dict.title}</span>
        {run ? (
          <Badge variant="secondary" className="border border-primary/30 bg-primary/10 px-1.5 text-[10px] text-primary">
            {dict.awaiting}
          </Badge>
        ) : null}
      </div>

      {plan ? (
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[11px]">
          <dt className="text-muted-foreground">{dict.targetTable}</dt>
          <dd className="font-mono">{plan.targetTable}</dd>
          <dt className="text-muted-foreground">{dict.strategy}</dt>
          <dd className="font-mono">{plan.strategy}</dd>
          {impact ? (
            <>
              <dt className="text-muted-foreground">{dict.affectedRows}</dt>
              <dd className="font-mono">
                {impact.affectedRows}
                <span className="ml-2 text-muted-foreground">
                  +{impact.insertedRows ?? "–"} ~{impact.updatedRows ?? "–"} -{impact.deletedRows ?? "–"}
                </span>
              </dd>
            </>
          ) : null}
        </dl>
      ) : (
        <p className="text-[11px] text-muted-foreground">{dict.noPreview}</p>
      )}

      {!run && latest && (
        <p
          className={
            latest.status === "failed"
              ? "text-[11px] break-words text-destructive"
              : "text-[11px] break-words text-muted-foreground"
          }
        >
          {latest.status === "completed"
            ? dict.lastCompleted.replace("{rows}", String(latest.writtenRows ?? 0))
            : latest.status === "failed"
              ? `${dict.lastFailed}${latest.errorCode ? `: ${latest.errorCode}` : ""}`
              : latest.status === "cancelled"
                ? dict.lastCancelled
                : dict.lastRunning}
        </p>
      )}

      <div className="flex items-center gap-1.5">
        <Button
          size="sm"
          variant="outline"
          className="h-6 gap-1 px-2 text-[11px]"
          disabled={disabled || busy !== null}
          onClick={() => void preview()}
        >
          {busy === "preview" ? <Loader2 className="size-3 animate-spin" /> : <FlaskConical className="size-3" />}
          {dict.rePreview}
        </Button>
        <Button
          size="sm"
          className="h-6 gap-1 px-2 text-[11px]"
          disabled={disabled || busy !== null || !run || !impact}
          onClick={() => void execute()}
        >
          {busy === "execute" ? <Loader2 className="size-3 animate-spin" /> : <Play className="size-3" />}
          {dict.execute}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          className="h-6 gap-1 px-2 text-[11px] text-muted-foreground"
          disabled={disabled || busy !== null || !run}
          onClick={() => void cancel()}
        >
          <X className="size-3" />
          {dict.cancel}
        </Button>
        <span className="ml-auto text-[10px] text-muted-foreground">{strategyDict.statusDeliverable}</span>
      </div>
    </div>
  );
}
