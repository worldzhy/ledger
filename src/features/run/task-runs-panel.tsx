import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  ChevronRight,
  CircleStop,
  GitBranch,
  GitCompareArrows,
  History,
  ListChecks,
  Loader2,
  Network,
  ShieldCheck,
} from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { ReviewPanel } from "@/features/dataset/review-panel";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { DagGraphDto, TaskRunDto } from "@/lib/bindings";

import { DagGraph } from "./dag-graph";
import { TaskApprovalPanel } from "./task-approval-panel";
import { TraceCard } from "./trace-card";

export function TaskRunsPanel({
  taskId,
  graph,
  runId,
  onSelectRun,
  refreshKey,
  disabled,
  onDone,
  onCompareRuns,
}: {
  taskId: string;
  graph: DagGraphDto | null;
  runId: string | null;
  onSelectRun: (runId: string | null) => void;
  refreshKey?: number;
  disabled: boolean;
  onDone: () => void;
  onCompareRuns: (comparison: { leftRunId: string; rightRunId: string }) => void;
}) {
  const dict = useDictionary().inspector;
  const formatTime = useFormatTime();
  const currentTaskId = useRef(taskId);
  const loadRequest = useRef(0);
  currentTaskId.current = taskId;
  const [runs, setRuns] = useState<TaskRunDto[]>([]);
  const [compareRunIds, setCompareRunIds] = useState<string[]>([]);
  const [view, setView] = useState<"dag" | "lineage" | "approvals" | "review">("dag");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = runs.find((row) => row.taskRunId === runId) ?? null;
  const writtenRows =
    run?.writtenRows ??
    (run?.deliverables.some((item) => item.writtenRows !== null && item.writtenRows !== undefined)
      ? run.deliverables.reduce((total, item) => total + (item.writtenRows ?? 0), 0)
      : null);
  const progress = run?.dagProgress ?? null;
  const paused = run?.status === "running" && Boolean(progress?.pausedReason);

  const load = useCallback(
    async (preferredRunId?: string | null) => {
      if (currentTaskId.current !== taskId) return;
      const request = ++loadRequest.current;
      const nextRuns = await api.listTaskRunsByTask(taskId);
      if (currentTaskId.current !== taskId || request !== loadRequest.current) return;
      setRuns(nextRuns);
      if (preferredRunId && !nextRuns.some((row) => row.taskRunId === preferredRunId)) {
        onSelectRun(null);
      }
    },
    [onSelectRun, taskId],
  );

  useEffect(() => {
    let cancelled = false;
    setError(null);
    void (async () => {
      try {
        await load(runId);
      } catch (caught) {
        if (!cancelled) setError(errorMessage(caught));
      }
    })();
    return () => {
      cancelled = true;
      loadRequest.current += 1;
    };
  }, [load, refreshKey]);

  useEffect(() => {
    setRuns([]);
    setCompareRunIds([]);
    setView("dag");
  }, [taskId]);

  useEffect(() => {
    setView("dag");
  }, [runId]);

  async function act(action: "next" | "abort") {
    if (!run) return;
    setBusy(action);
    setError(null);
    try {
      const nextRun = await (action === "next" ? api.taskRunNext(run.taskRunId) : api.taskRunAbort(run.taskRunId));
      if (currentTaskId.current !== taskId) return;
      await load(nextRun.taskRunId);
      onDone();
    } catch (caught) {
      if (currentTaskId.current === taskId) setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  async function completeApprovalAction(nextRun: TaskRunDto) {
    await load(nextRun.taskRunId);
    onSelectRun(nextRun.taskRunId);
    onDone();
  }

  function compareSelectedRuns() {
    const [left, right] = runs
      .filter((item) => compareRunIds.includes(item.taskRunId))
      .sort((left, right) => left.startedAt.localeCompare(right.startedAt));
    if (left && right) {
      onCompareRuns({ leftRunId: left.taskRunId, rightRunId: right.taskRunId });
    }
  }

  return (
    <div className="space-y-3 rounded-lg border bg-card/40 p-3">
      {!run ? (
        <section className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <h2 className="flex items-center gap-1.5 text-xs font-medium">
              <History className="size-3.5" />
              {dict.dagRunsTitle}
            </h2>
            {runs.length > 1 && (
              <Button
                size="sm"
                variant="outline"
                className="h-7 gap-1.5 px-2.5 text-xs"
                disabled={compareRunIds.length !== 2}
                onClick={compareSelectedRuns}
              >
                <GitCompareArrows className="size-3.5" />
                {dict.dagRunsCompare}
              </Button>
            )}
          </div>
          {runs.length > 1 && <p className="text-[10px] text-muted-foreground">{dict.dagRunsCompareHint}</p>}
          {runs.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.dagRunsEmpty}</p>
          ) : (
            <ul className="divide-y divide-border rounded-md border border-border/70">
              {runs.map((item) => (
                <li key={item.taskRunId} className="flex items-center gap-2 px-2.5">
                  <input
                    type="checkbox"
                    className="size-3.5 shrink-0 accent-primary"
                    aria-label={`${dict.dagRunCompareSelect}: ${item.taskRunId}`}
                    checked={compareRunIds.includes(item.taskRunId)}
                    disabled={!compareRunIds.includes(item.taskRunId) && compareRunIds.length >= 2}
                    onChange={() =>
                      setCompareRunIds((current) =>
                        current.includes(item.taskRunId)
                          ? current.filter((id) => id !== item.taskRunId)
                          : [...current, item.taskRunId],
                      )
                    }
                  />
                  <button
                    type="button"
                    data-testid={`task-run-${item.taskRunId}`}
                    className="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2 py-2 text-left text-xs hover:bg-accent/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
                    onClick={() => onSelectRun(item.taskRunId)}
                  >
                    <Badge variant={item.status === "failed" ? "destructive" : "outline"}>
                      {dict.dagRunStatuses[item.status] ?? item.status}
                    </Badge>
                    <span className="min-w-0">
                      <span className="block truncate font-mono text-[10px]">{item.taskRunId}</span>
                      <span className="block text-[10px] text-muted-foreground">{item.phase}</span>
                    </span>
                    <span className="text-[10px] tabular-nums text-muted-foreground">{formatTime(item.startedAt)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      ) : (
        <>
          <div className="flex items-center gap-2">
            <Button size="sm" variant="ghost" className="h-7 gap-1.5 px-2.5 text-xs" onClick={() => onSelectRun(null)}>
              <ArrowLeft className="size-3.5" />
              {dict.dagRunsBack}
            </Button>
          </div>

          <section className="space-y-1.5 rounded-md border bg-background/60 p-2.5 text-xs">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium">{dict.dagRunDetail}</span>
              <Badge variant={run.status === "failed" ? "destructive" : "outline"}>
                {dict.dagRunStatuses[run.status] ?? run.status}
              </Badge>
              <span className="break-all font-mono text-[10px] text-muted-foreground">{run.taskRunId}</span>
            </div>
            <p className="text-muted-foreground">
              {dict.dagRunStarted}: {formatTime(run.startedAt)}
              {run.finishedAt ? ` · ${dict.dagRunFinished}: ${formatTime(run.finishedAt)}` : ""}
            </p>
            {writtenRows !== null && (
              <p className="text-muted-foreground">
                {dict.dagRunWrittenRows}: {writtenRows}
              </p>
            )}
            {run.errorCode && (
              <p className="break-all text-destructive">
                {dict.dagRunError}: {run.errorCode}
              </p>
            )}
          </section>

          <div className="flex gap-1 border-b pb-2">
            <Button
              size="sm"
              variant={view === "dag" ? "secondary" : "ghost"}
              className="h-7 gap-1.5 px-2.5 text-xs"
              onClick={() => setView("dag")}
            >
              <Network className="size-3.5" />
              {dict.dagViewDag}
            </Button>
            <Button
              size="sm"
              variant={view === "lineage" ? "secondary" : "ghost"}
              className="h-7 gap-1.5 px-2.5 text-xs"
              onClick={() => setView("lineage")}
            >
              <GitBranch className="size-3.5" />
              {dict.dagViewLineage}
            </Button>
            <Button
              size="sm"
              variant={view === "approvals" ? "secondary" : "ghost"}
              className="h-7 gap-1.5 px-2.5 text-xs"
              onClick={() => setView("approvals")}
            >
              <ShieldCheck className="size-3.5" />
              {dict.dagViewApprovals}
            </Button>
            <Button
              size="sm"
              variant={view === "review" ? "secondary" : "ghost"}
              className="h-7 gap-1.5 px-2.5 text-xs"
              onClick={() => setView("review")}
            >
              <ListChecks className="size-3.5" />
              {dict.dagViewReview}
            </Button>
          </div>

          {view === "lineage" ? (
            <TraceCard taskRunId={run.taskRunId} refreshKey={refreshKey} />
          ) : view === "approvals" ? (
            <TaskApprovalPanel taskId={taskId} run={run} disabled={disabled} onDone={completeApprovalAction} />
          ) : view === "review" ? (
            <ReviewPanel taskRunId={run.taskRunId} disabled={disabled} onRetryTransform={() => undefined} />
          ) : !graph || graph.nodes.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.dagNoGraph}</p>
          ) : (
            <>
              {paused && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="secondary"
                    className="h-7 gap-1.5 px-2.5 text-xs"
                    disabled={disabled || busy !== null}
                    onClick={() => void act("next")}
                  >
                    {busy === "next" ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <ChevronRight className="size-3.5" />
                    )}
                    {dict.dagNext}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7 gap-1.5 px-2.5 text-xs text-destructive"
                    disabled={disabled || busy !== null}
                    onClick={() => void act("abort")}
                  >
                    <CircleStop className="size-3.5" />
                    {dict.dagAbort}
                  </Button>
                </div>
              )}

              {paused && (
                <p className="rounded-md bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-700 dark:text-amber-400">
                  {dict.dagPaused} · {progress?.pausedReason}
                </p>
              )}

              <DagGraph
                graph={graph}
                progress={progress}
                graphKey={taskId}
                selectionResetKey={`${taskId}:${run.taskRunId}`}
              />
            </>
          )}
        </>
      )}

      {error && <ErrorNotice message={error} onDismiss={() => setError(null)} />}
    </div>
  );
}
