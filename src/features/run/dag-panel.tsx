import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronRight, CircleStop, Loader2, Play, SkipForward } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { DagGraphDto, DagNodeDto, TaskRunDto } from "@/lib/bindings";

type NodeStatus = "current" | "completed" | "failed" | "pending";

/**
 * The task's finalized DAG: nodes, edges, stepwise progress and run controls.
 *
 * The layout is one column per topological depth, so a pipeline reads left to
 * right without pulling a graph library into the bundle. `dagProgress` comes
 * from the newest deliverable run, so the panel also shows where a stepwise run
 * paused and which datasets the completed nodes produced.
 */
export function DagPanel({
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
  const dict = useDictionary().inspector;
  const [graph, setGraph] = useState<DagGraphDto | null>(null);
  const [run, setRun] = useState<TaskRunDto | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [dag, runs] = await Promise.all([api.taskGraph(taskId), api.listTaskRunsByTask(taskId)]);
    setGraph(dag);
    setRun(runs.find((row) => row.phase === "deliverable") ?? null);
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

  const progress = run?.dagProgress ?? null;
  const completed = useMemo(() => new Set(progress?.completedNodes ?? []), [progress]);
  const failed = useMemo(() => new Set(progress?.failedNodes ?? []), [progress]);
  const paused = run?.status === "running" && Boolean(progress?.pausedReason);
  const columns = useMemo(() => layers(graph), [graph]);
  const outputs = useMemo(
    () => new Map((progress?.outputs ?? []).map((output) => [output.nodeId, output.path])),
    [progress],
  );

  function statusOf(nodeId: string): NodeStatus {
    if (failed.has(nodeId)) {
      return "failed";
    }
    if (completed.has(nodeId)) {
      return "completed";
    }
    return progress?.currentNode === nodeId ? "current" : "pending";
  }

  async function act(action: "full" | "stepwise" | "next" | "abort") {
    setBusy(action);
    setError(null);
    try {
      if (action === "full") {
        await api.taskRunStart(taskId, "full");
      } else if (action === "stepwise") {
        await api.taskRunStart(taskId, "stepwise");
      } else if (run) {
        await (action === "next" ? api.taskRunNext(run.taskRunId) : api.taskRunAbort(run.taskRunId));
      }
      await load();
      onDone();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  if (!graph || graph.nodes.length === 0) {
    return <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">{dict.dagNoGraph}</p>;
  }

  return (
    <div className="space-y-2 rounded-md border p-2">
      <div className="flex flex-wrap items-center gap-1">
        <Button
          size="sm"
          className="h-6 gap-1 px-2 text-[11px]"
          disabled={disabled || busy !== null}
          onClick={() => void act("full")}
        >
          {busy === "full" ? <Loader2 className="size-3 animate-spin" /> : <Play className="size-3" />}
          {dict.dagRunFull}
        </Button>
        <Button
          size="sm"
          variant="outline"
          className="h-6 gap-1 px-2 text-[11px]"
          disabled={disabled || busy !== null}
          onClick={() => void act("stepwise")}
        >
          {busy === "stepwise" ? <Loader2 className="size-3 animate-spin" /> : <SkipForward className="size-3" />}
          {dict.dagRunStep}
        </Button>
        {paused && (
          <>
            <Button
              size="sm"
              variant="secondary"
              className="h-6 gap-1 px-2 text-[11px]"
              disabled={disabled || busy !== null}
              onClick={() => void act("next")}
            >
              {busy === "next" ? <Loader2 className="size-3 animate-spin" /> : <ChevronRight className="size-3" />}
              {dict.dagNext}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-6 gap-1 px-2 text-[11px] text-destructive"
              disabled={disabled || busy !== null}
              onClick={() => void act("abort")}
            >
              <CircleStop className="size-3" />
              {dict.dagAbort}
            </Button>
          </>
        )}
      </div>

      {paused && (
        <p className="rounded bg-amber-500/10 px-2 py-1 text-[10px] text-amber-700 dark:text-amber-400">
          {dict.dagPaused} · {progress?.pausedReason}
        </p>
      )}

      <div className="flex items-stretch gap-1 overflow-x-auto pb-1">
        {columns.map((column, index) => (
          <div key={index} className="flex items-center gap-1">
            {index > 0 && <ChevronRight className="size-3 shrink-0 text-muted-foreground" />}
            <div className="flex min-w-32 flex-col gap-1">
              {column.map((node) => {
                const status = statusOf(node.nodeId);
                return (
                  <button
                    key={node.nodeId}
                    type="button"
                    className={`rounded border px-2 py-1 text-left text-[10px] transition-colors hover:bg-accent ${nodeTone(status)}`}
                    onClick={() => setSelected((current) => (current === node.nodeId ? null : node.nodeId))}
                  >
                    <span className="flex items-center justify-between gap-1">
                      <span className="font-mono text-[9px] uppercase tracking-wide text-muted-foreground">
                        {node.kind}
                      </span>
                      <span className={`text-[9px] font-semibold ${statusText(status)}`}>{statusLabel(status)}</span>
                    </span>
                    <span className="mt-0.5 block truncate" title={node.label}>
                      {node.label}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>
        ))}
      </div>

      {selected && (
        <NodeDetail node={selected} graph={graph} status={statusOf(selected)} output={outputs.get(selected)} />
      )}

      {error && <ErrorNotice message={error} onDismiss={() => setError(null)} />}
    </div>
  );

  function statusLabel(status: NodeStatus): string {
    return {
      current: dict.dagNodeCurrent,
      completed: dict.dagNodeCompleted,
      failed: dict.dagNodeFailed,
      pending: dict.dagNodePending,
    }[status];
  }
}

function NodeDetail({
  node,
  graph,
  status,
  output,
}: {
  node: string;
  graph: DagGraphDto;
  status: NodeStatus;
  output: string | undefined;
}) {
  const dict = useDictionary().inspector;
  const found = graph.nodes.find((candidate) => candidate.nodeId === node);
  const upstream = graph.edges.filter((edge) => edge.toNode === node).map((edge) => edge.fromNode);
  const downstream = graph.edges.filter((edge) => edge.fromNode === node).map((edge) => edge.toNode);

  return (
    <div className="rounded bg-muted/40 p-2 text-[10px]">
      <p className="font-mono">{node}</p>
      <p className="mt-0.5 text-muted-foreground">
        {found?.kind} · {found?.label}
      </p>
      <p className="mt-0.5 text-muted-foreground">
        {status} · in: {upstream.join(", ") || "—"} · out: {downstream.join(", ") || "—"}
      </p>
      {output && (
        <p className="mt-0.5 break-all text-muted-foreground">
          {dict.dagOutputs}: <span className="font-mono">{output}</span>
        </p>
      )}
    </div>
  );
}

function nodeTone(status: NodeStatus): string {
  switch (status) {
    case "failed":
      return "border-destructive bg-destructive/5";
    case "completed":
      return "border-success/50 bg-success/5";
    case "current":
      return "border-primary bg-primary/5";
    default:
      return "border-border bg-background";
  }
}

function statusText(status: NodeStatus): string {
  switch (status) {
    case "failed":
      return "text-destructive";
    case "completed":
      return "text-success";
    case "current":
      return "text-primary";
    default:
      return "text-muted-foreground";
  }
}

/**
 * Groups nodes into columns by longest-path depth.
 *
 * `TaskGraph::validate` already rejected cycles before the graph was stored, so
 * a bounded relaxation is enough here; the bound keeps a malformed row from
 * looping forever.
 */
function layers(graph: DagGraphDto | null): DagNodeDto[][] {
  if (!graph || graph.nodes.length === 0) {
    return [];
  }
  const depth = new Map<string, number>(graph.nodes.map((node) => [node.nodeId, 0]));
  for (let pass = 0; pass < graph.nodes.length; pass += 1) {
    let changed = false;
    for (const edge of graph.edges) {
      const from = depth.get(edge.fromNode) ?? 0;
      const to = depth.get(edge.toNode) ?? 0;
      if (to < from + 1) {
        depth.set(edge.toNode, from + 1);
        changed = true;
      }
    }
    if (!changed) {
      break;
    }
  }
  const columns = new Map<number, DagNodeDto[]>();
  for (const node of graph.nodes) {
    const level = depth.get(node.nodeId) ?? 0;
    const column = columns.get(level) ?? [];
    column.push(node);
    columns.set(level, column);
  }
  return [...columns.entries()].sort(([left], [right]) => left - right).map(([, column]) => column);
}
