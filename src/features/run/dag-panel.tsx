import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronRight, CircleStop, Loader2, Play, SkipForward } from "lucide-react";
import { Background, Controls, MarkerType, ReactFlow, type Edge, type Node, type NodeProps } from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { declaredScriptSelection, type ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { DagGraphDto, TaskRunDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

import { DagResources } from "./dag-resources";

type NodeStatus = "current" | "completed" | "failed" | "pending";

/** Data carried by every graph node in the React Flow canvas. */
type DagNodeData = {
  kind: string;
  label: string;
  status: NodeStatus;
  /** Localized status label, resolved by the panel for the current locale. */
  statusLabel: string;
};

/**
 * The task's finalized DAG: nodes, edges, stepwise progress and run controls.
 *
 * React Flow renders the graph; the layout is one column per topological depth
 * (computed in [`positions`]), so a pipeline reads left to right. `dagProgress`
 * comes from the newest deliverable run, so the panel also shows where a
 * stepwise run paused and which datasets the completed nodes produced.
 */
export function DagPanel({
  taskId,
  taskName,
  refreshKey,
  disabled,
  onDone,
  onOpenScript,
  onPreviewDataset,
}: {
  taskId: string;
  taskName: string;
  refreshKey?: number;
  disabled: boolean;
  onDone: () => void;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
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
  const outputs = useMemo(
    () => new Map((progress?.outputs ?? []).map((output) => [output.nodeId, output.output])),
    [progress],
  );

  const statusOf = useCallback(
    (nodeId: string): NodeStatus => {
      if (failed.has(nodeId)) {
        return "failed";
      }
      if (completed.has(nodeId)) {
        return "completed";
      }
      return progress?.currentNode === nodeId ? "current" : "pending";
    },
    [completed, failed, progress],
  );

  const statusLabel = useCallback(
    (status: NodeStatus): string =>
      ({
        current: dict.dagNodeCurrent,
        completed: dict.dagNodeCompleted,
        failed: dict.dagNodeFailed,
        pending: dict.dagNodePending,
      })[status],
    [dict],
  );

  const nodes = useMemo<Node<DagNodeData>[]>(() => {
    if (!graph) {
      return [];
    }
    const places = positions(graph);
    return graph.nodes.map((node) => {
      const status = statusOf(node.nodeId);
      return {
        id: node.nodeId,
        type: "dag",
        position: places.get(node.nodeId) ?? { x: 0, y: 0 },
        data: {
          kind: node.kind,
          label: node.label,
          status,
          statusLabel: statusLabel(status),
        },
        draggable: false,
        connectable: false,
      };
    });
  }, [graph, statusOf, statusLabel]);

  const edges = useMemo<Edge[]>(
    () =>
      (graph?.edges ?? []).map((edge) => ({
        id: `${edge.fromNode}->${edge.toNode}`,
        source: edge.fromNode,
        target: edge.toNode,
        type: "smoothstep",
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14 },
        animated: progress?.currentNode === edge.toNode,
      })),
    [graph, progress],
  );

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

      <div className="h-56 w-full overflow-hidden rounded border bg-background">
        <ReactFlow
          nodes={nodes}
          edges={edges}
          nodeTypes={NODE_TYPES}
          nodesDraggable={false}
          nodesConnectable={false}
          fitView
          proOptions={{ hideAttribution: true }}
          onNodeClick={(_, node) => setSelected((current) => (current === node.id ? null : node.id))}
        >
          <Background gap={16} size={1} />
          <Controls showInteractive={false} />
        </ReactFlow>
      </div>

      {selected && (
        <NodeDetail node={selected} graph={graph} status={statusOf(selected)} output={outputs.get(selected)} />
      )}

      <div className="max-h-80 overflow-y-auto">
        <DagResources
          resources={graph.resources}
          selectedNodeId={selected}
          onOpenScript={(script) => onOpenScript(declaredScriptSelection({ taskId, name: taskName }, script))}
          onPreviewDataset={onPreviewDataset}
        />
      </div>

      {error && <ErrorNotice message={error} onDismiss={() => setError(null)} />}
    </div>
  );
}

const NODE_TYPES = { dag: DagFlowNode };

/** One node card inside the canvas. */
function DagFlowNode({ data }: NodeProps<Node<DagNodeData>>) {
  return (
    <div className={`w-40 rounded border px-2 py-1 text-[10px] ${nodeTone(data.status)}`}>
      <span className="flex items-center justify-between gap-1">
        <span className="font-mono text-[9px] uppercase tracking-wide text-muted-foreground">{data.kind}</span>
        <span className={`text-[9px] font-semibold ${statusText(data.status)}`}>{data.statusLabel}</span>
      </span>
      <span className="mt-0.5 block truncate" title={data.label}>
        {data.label}
      </span>
    </div>
  );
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
 * Places every node by longest-path depth: column = depth, row = index within
 * the depth. `TaskGraph::validate` rejected cycles before the graph was stored,
 * and the bounded relaxation keeps a malformed row from looping forever.
 */
function positions(graph: DagGraphDto | null): Map<string, { x: number; y: number }> {
  const placed = new Map<string, { x: number; y: number }>();
  if (!graph || graph.nodes.length === 0) {
    return placed;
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
  const rows = new Map<number, number>();
  for (const node of graph.nodes) {
    const column = depth.get(node.nodeId) ?? 0;
    const row = rows.get(column) ?? 0;
    rows.set(column, row + 1);
    placed.set(node.nodeId, { x: column * 220, y: row * 84 });
  }
  return placed;
}
