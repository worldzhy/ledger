import { useCallback, useEffect, useState } from "react";
import { Check, FlaskConical, Loader2, Play, RotateCcw, ShieldCheck, X } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { DeliverableDto, TaskRunDto } from "@/lib/bindings";

/**
 * Approval surface for one finalized task's write-back.
 *
 * A run is the whole graph; each load node inside it is an independent sink
 * with its own plan, dry-run measurement and approval. The preview pass runs the
 * producers once and pins their outputs on the run, so the later execute reuses
 * exactly the rows that were measured.
 *
 * Every sink must be approved before anything is written: the executor refuses
 * a run that still has a sink awaiting confirmation.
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
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [pending, runs] = await Promise.all([api.taskRunListPending(), api.listTaskRunsByTask(taskId)]);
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
      await api.taskRunPreview(taskId);
      await load();
      onDone();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  async function approve(sink: DeliverableDto) {
    if (!run || !sink.plan || !sink.approvedRowImpact) {
      return;
    }
    setBusy(`approve:${sink.nodeId}`);
    setError(null);
    try {
      await api.taskRunApprove(run.taskRunId, sink.nodeId, sink.plan, sink.approvedRowImpact);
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

  const sinks = run?.deliverables ?? [];
  const readyToExecute =
    sinks.length > 0 && sinks.every((sink) => sink.status === "approved" || sink.status === "completed");

  return (
    <div className="mt-2 space-y-2 rounded-md border border-border bg-background/60 p-2.5">
      {error && <ErrorNotice variant="compact" message={error} />}

      <div className="flex items-center gap-2 text-[11px] font-medium text-foreground">
        <ShieldCheck className="size-3.5" />
        <span>{dict.title}</span>
        {run ? (
          <Badge variant="secondary" className="border border-primary/30 bg-primary/10 px-1.5 text-[10px] text-primary">
            {statusLabel(dict, run.status)}
          </Badge>
        ) : null}
      </div>

      {sinks.length === 0 ? (
        <p className="text-[11px] text-muted-foreground">{dict.noPreview}</p>
      ) : (
        <div className="space-y-2">
          {sinks.map((sink) => (
            <div key={sink.nodeId} className="rounded-md border border-border/70 bg-background/70 p-2">
              <div className="flex items-center gap-2 text-[11px]">
                <span className="font-mono text-muted-foreground">{sink.nodeId}</span>
                <Badge
                  variant="secondary"
                  className={
                    sink.status === "failed"
                      ? "border border-destructive/40 bg-destructive/10 px-1.5 text-[10px] text-destructive"
                      : "border border-border px-1.5 text-[10px] text-muted-foreground"
                  }
                >
                  {statusLabel(dict, sink.status)}
                </Badge>
                <span className="ml-auto flex items-center gap-1.5">
                  {sink.status === "awaiting_confirmation" && (
                    <Button
                      size="sm"
                      className="h-6 gap-1 px-2 text-[11px]"
                      disabled={disabled || busy !== null}
                      onClick={() => void approve(sink)}
                    >
                      {busy === `approve:${sink.nodeId}` ? (
                        <Loader2 className="size-3 animate-spin" />
                      ) : (
                        <Check className="size-3" />
                      )}
                      {dict.approve}
                    </Button>
                  )}
                  {sink.status === "failed" && (
                    <Button
                      size="sm"
                      variant="outline"
                      className="h-6 gap-1 px-2 text-[11px]"
                      disabled={disabled || busy !== null}
                      onClick={() => void preview()}
                    >
                      {busy === "preview" ? (
                        <Loader2 className="size-3 animate-spin" />
                      ) : (
                        <RotateCcw className="size-3" />
                      )}
                      {dict.retry}
                    </Button>
                  )}
                </span>
              </div>

              <dl className="mt-1 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[11px]">
                <dt className="text-muted-foreground">{dict.targetTable}</dt>
                <dd className="font-mono">{sink.plan?.targetTable ?? "–"}</dd>
                <dt className="text-muted-foreground">{dict.strategy}</dt>
                <dd className="font-mono">{sink.plan?.strategy ?? "–"}</dd>
                <dt className="text-muted-foreground">{dict.affectedRows}</dt>
                <dd className="font-mono">
                  {sink.approvedRowImpact ? (
                    <>
                      {sink.approvedRowImpact.affectedRows}
                      <span className="ml-2 text-muted-foreground">
                        +{sink.approvedRowImpact.insertedRows ?? "–"} ~{sink.approvedRowImpact.updatedRows ?? "–"} -
                        {sink.approvedRowImpact.deletedRows ?? "–"}
                      </span>
                    </>
                  ) : (
                    "–"
                  )}
                </dd>
                {sink.status === "completed" && (
                  <>
                    <dt className="text-muted-foreground">{dict.writtenRows}</dt>
                    <dd className="font-mono">{sink.writtenRows ?? 0}</dd>
                  </>
                )}
                {sink.errorCode && (
                  <>
                    <dt className="text-muted-foreground">{dict.sinkError}</dt>
                    <dd className="break-words text-destructive">{sink.errorCode}</dd>
                  </>
                )}
              </dl>
            </div>
          ))}
        </div>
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
          disabled={disabled || busy !== null || !readyToExecute}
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

/** Localized label for a run or sink status. */
function statusLabel(dict: Record<string, string>, status: string): string {
  switch (status) {
    case "awaiting_confirmation":
      return dict.statusAwaiting;
    case "approved":
      return dict.statusApproved;
    case "running":
      return dict.statusRunning;
    case "completed":
      return dict.statusCompleted;
    case "failed":
      return dict.statusFailed;
    case "cancelled":
      return dict.statusCancelled;
    default:
      return status;
  }
}
