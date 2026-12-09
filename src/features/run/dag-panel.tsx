import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import {
  CheckCircle2,
  ChevronRight,
  Circle,
  CircleStop,
  CircleX,
  Database,
  FileInput,
  Loader2,
  Maximize2,
  Play,
  SkipForward,
  ZoomIn,
  ZoomOut,
  Workflow,
} from "lucide-react";
import {
  Background,
  BackgroundVariant,
  BaseEdge,
  Handle,
  MarkerType,
  Panel,
  Position,
  ReactFlow,
  getSmoothStepPath,
  useReactFlow,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeChangeset,
  type NodeProps,
} from "@xyflow/react";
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
type EdgeTone = "active" | "completed" | "default" | "selected";

/** Data carried by every graph node in the React Flow canvas. */
type DagNodeData = {
  nodeId: string;
  kind: string;
  label: string;
  status: NodeStatus;
  /** Localized status label, resolved by the panel for the current locale. */
  statusLabel: string;
  neighbor: boolean;
  dimmed: boolean;
};

type DagEdgeData = {
  tone: EdgeTone;
  dimmed: boolean;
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
  const canvas = useRef<HTMLDivElement>(null);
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

  // A different task renders a different graph: drop the previous selection
  // so a stale node id can neither dim the new canvas nor keep its detail
  // card alive.
  useEffect(() => {
    setSelected(null);
  }, [taskId]);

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

  const neighbors = useMemo(() => {
    const result = new Set<string>();
    if (selected) {
      for (const edge of graph?.edges ?? []) {
        if (edge.fromNode === selected) {
          result.add(edge.toNode);
        }
        if (edge.toNode === selected) {
          result.add(edge.fromNode);
        }
      }
    }
    return result;
  }, [graph, selected]);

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
          nodeId: node.nodeId,
          kind: node.kind,
          label: node.label,
          status,
          statusLabel: statusLabel(status),
          neighbor: neighbors.has(node.nodeId),
          dimmed: selected !== null && selected !== node.nodeId && !neighbors.has(node.nodeId),
        },
        selected: selected === node.nodeId,
        draggable: false,
        connectable: false,
      };
    });
  }, [graph, neighbors, selected, statusOf, statusLabel]);

  const edges = useMemo<Edge<DagEdgeData>[]>(
    () =>
      (graph?.edges ?? []).map((edge) => {
        const active = progress?.currentNode === edge.toNode;
        const connected = selected === edge.fromNode || selected === edge.toNode;
        const complete = completed.has(edge.fromNode) && completed.has(edge.toNode);
        const tone: EdgeTone = active ? "active" : connected ? "selected" : complete ? "completed" : "default";
        return {
          id: `${edge.fromNode}->${edge.toNode}`,
          source: edge.fromNode,
          target: edge.toNode,
          type: "dag",
          data: { tone, dimmed: selected !== null && !connected },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            width: 16,
            height: 16,
            color: edgeColor(tone),
          },
          animated: active,
        };
      }),
    [completed, graph, progress, selected],
  );

  // Node positions and data are derived, so only selection changes need to
  // flow back: without this, keyboard Enter/Escape selections never reach the
  // controlled `selected` state.
  function handleNodesChange(changes: NodeChangeset<Node<DagNodeData>>) {
    for (const change of changes) {
      if (change.type !== "select") {
        continue;
      }
      setSelected((current) => {
        if (change.selected) {
          return change.id;
        }
        return current === change.id ? null : current;
      });
    }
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
    return <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.dagNoGraph}</p>;
  }

  return (
    <div className="space-y-3 rounded-lg border bg-card/40 p-3">
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          className="h-7 gap-1.5 px-2.5 text-xs"
          disabled={disabled || busy !== null}
          onClick={() => void act("full")}
        >
          {busy === "full" ? <Loader2 className="size-3.5 animate-spin" /> : <Play className="size-3.5" />}
          {dict.dagRunFull}
        </Button>
        <Button
          size="sm"
          variant="outline"
          className="h-7 gap-1.5 px-2.5 text-xs"
          disabled={disabled || busy !== null}
          onClick={() => void act("stepwise")}
        >
          {busy === "stepwise" ? <Loader2 className="size-3.5 animate-spin" /> : <SkipForward className="size-3.5" />}
          {dict.dagRunStep}
        </Button>
        {paused && (
          <>
            <Button
              size="sm"
              variant="secondary"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={disabled || busy !== null}
              onClick={() => void act("next")}
            >
              {busy === "next" ? <Loader2 className="size-3.5 animate-spin" /> : <ChevronRight className="size-3.5" />}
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
          </>
        )}
      </div>

      {paused && (
        <p className="rounded-md bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-700 dark:text-amber-400">
          {dict.dagPaused} · {progress?.pausedReason}
        </p>
      )}

      <div
        ref={canvas}
        className="relative h-[clamp(320px,48vh,560px)] w-full overflow-hidden rounded-lg border bg-muted/20 shadow-inner"
      >
        <ReactFlow
          key={taskId}
          nodes={nodes}
          edges={edges}
          nodeTypes={NODE_TYPES}
          edgeTypes={EDGE_TYPES}
          nodesDraggable={false}
          nodesConnectable={false}
          elementsSelectable
          minZoom={0.35}
          maxZoom={1.75}
          fitView
          fitViewOptions={{ padding: 0.18, maxZoom: 1 }}
          proOptions={{ hideAttribution: true }}
          onNodeClick={(_, node) => setSelected((current) => (current === node.id ? null : node.id))}
          onNodesChange={handleNodesChange}
          onPaneClick={() => setSelected(null)}
        >
          <Background variant={BackgroundVariant.Dots} gap={20} size={1.25} color="var(--border)" />
          <DagCanvasControls container={canvas} />
        </ReactFlow>

        {selected && (
          <div className="pointer-events-none absolute inset-x-3 bottom-3 z-10 pr-12">
            <NodeDetail
              node={selected}
              graph={graph}
              status={statusLabel(statusOf(selected))}
              output={outputs.get(selected)}
            />
          </div>
        )}
      </div>

      <div className="max-h-64 overflow-y-auto">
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
const EDGE_TYPES = { dag: DagFlowEdge };

/** One node card inside the canvas. */
function DagFlowNode({ data, selected }: NodeProps<Node<DagNodeData>>) {
  return (
    <div
      className={`flex h-16 w-60 items-center gap-3 rounded-lg border px-3 shadow-sm transition-[border-color,box-shadow,opacity] ${nodeTone(
        data.status,
      )} ${selected ? "border-primary ring-2 ring-primary/20 shadow-md" : data.neighbor ? "border-primary/50" : ""} ${
        data.dimmed ? "opacity-30" : "opacity-100"
      }`}
    >
      <Handle type="target" position={Position.Left} className="!size-1.5 !border-0 !bg-muted-foreground/60" />
      <span className={`flex size-9 shrink-0 items-center justify-center rounded-md ${kindTone(data.kind)}`}>
        {kindIcon(data.kind)}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="truncate text-sm font-medium" title={data.label}>
            {data.label}
          </span>
          <span className="shrink-0 text-[9px] font-medium uppercase tracking-wider text-muted-foreground">
            {data.kind}
          </span>
        </span>
        <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground" title={data.nodeId}>
          {data.nodeId}
        </span>
      </span>
      <span className={`flex shrink-0 items-center gap-1 text-[10px] font-medium ${statusText(data.status)}`}>
        {statusIcon(data.status)}
        {data.statusLabel}
      </span>
      <Handle type="source" position={Position.Right} className="!size-1.5 !border-0 !bg-muted-foreground/60" />
    </div>
  );
}

function DagFlowEdge({
  id,
  sourceX,
  sourceY,
  sourcePosition,
  targetX,
  targetY,
  targetPosition,
  markerEnd,
  animated,
  data,
}: EdgeProps<Edge<DagEdgeData>>) {
  const [path] = getSmoothStepPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
    borderRadius: 12,
    offset: 24,
  });
  const tone = data?.tone ?? "default";
  return (
    <BaseEdge
      id={id}
      path={path}
      markerEnd={markerEnd}
      className={animated ? "animated" : undefined}
      style={{
        stroke: edgeColor(tone),
        strokeWidth: tone === "active" || tone === "selected" ? 2.25 : 1.5,
        opacity: data?.dimmed ? 0.12 : tone === "default" ? 0.65 : 1,
        transition: "stroke 150ms, opacity 150ms",
      }}
    />
  );
}

function DagCanvasControls({ container }: { container: RefObject<HTMLDivElement | null> }) {
  const dict = useDictionary().inspector;
  const { fitView, zoomIn, zoomOut } = useReactFlow();

  useEffect(() => {
    const element = container.current;
    if (!element) {
      return;
    }
    let timeout: ReturnType<typeof setTimeout> | undefined;
    let previous = { width: 0, height: 0 };
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      if (width === 0 || height === 0 || (width === previous.width && height === previous.height)) {
        return;
      }
      previous = { width, height };
      clearTimeout(timeout);
      timeout = setTimeout(() => {
        void fitView({ padding: 0.18, maxZoom: 1, duration: 180 });
      }, 220);
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      clearTimeout(timeout);
    };
  }, [container, fitView]);

  return (
    <Panel position="bottom-right" className="flex overflow-hidden rounded-md border bg-background/95 shadow-sm">
      <Button
        size="icon"
        variant="ghost"
        className="size-7 rounded-none"
        aria-label={dict.dagZoomIn}
        title={dict.dagZoomIn}
        onClick={() => void zoomIn({ duration: 150 })}
      >
        <ZoomIn className="size-3.5" />
      </Button>
      <Button
        size="icon"
        variant="ghost"
        className="size-7 rounded-none border-x"
        aria-label={dict.dagZoomOut}
        title={dict.dagZoomOut}
        onClick={() => void zoomOut({ duration: 150 })}
      >
        <ZoomOut className="size-3.5" />
      </Button>
      <Button
        size="icon"
        variant="ghost"
        className="size-7 rounded-none"
        aria-label={dict.dagFitView}
        title={dict.dagFitView}
        onClick={() => void fitView({ padding: 0.18, maxZoom: 1, duration: 180 })}
      >
        <Maximize2 className="size-3.5" />
      </Button>
    </Panel>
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
  status: string;
  output: string | undefined;
}) {
  const dict = useDictionary().inspector;
  const found = graph.nodes.find((candidate) => candidate.nodeId === node);
  const upstream = graph.edges.filter((edge) => edge.toNode === node).map((edge) => edge.fromNode);
  const downstream = graph.edges.filter((edge) => edge.fromNode === node).map((edge) => edge.toNode);

  return (
    <div className="pointer-events-auto max-h-28 overflow-y-auto rounded-lg border bg-background/95 p-3 text-xs shadow-lg backdrop-blur">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate font-mono font-medium">{node}</p>
        <p className="shrink-0 text-muted-foreground">{status}</p>
      </div>
      <p className="mt-1 truncate text-muted-foreground">
        {found?.kind} · {found?.label}
      </p>
      <p className="mt-1 truncate text-muted-foreground">
        in: {upstream.join(", ") || "—"} · out: {downstream.join(", ") || "—"}
      </p>
      {output && (
        <p className="mt-1 break-all text-muted-foreground">
          {dict.dagOutputs}: <span className="font-mono">{output}</span>
        </p>
      )}
    </div>
  );
}

function kindIcon(kind: string) {
  const className = "size-4";
  if (kind === "extract") {
    return <FileInput className={className} />;
  }
  if (kind === "transform") {
    return <Workflow className={className} />;
  }
  return <Database className={className} />;
}

function kindTone(kind: string): string {
  if (kind === "extract") {
    return "bg-sky-500/10 text-sky-700 dark:text-sky-300";
  }
  if (kind === "transform") {
    return "bg-violet-500/10 text-violet-700 dark:text-violet-300";
  }
  return "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300";
}

function statusIcon(status: NodeStatus) {
  const className = "size-3";
  switch (status) {
    case "failed":
      return <CircleX className={className} />;
    case "completed":
      return <CheckCircle2 className={className} />;
    case "current":
      return <Loader2 className={`${className} animate-spin`} />;
    default:
      return <Circle className={className} />;
  }
}

function nodeTone(status: NodeStatus): string {
  switch (status) {
    case "failed":
      return "border-destructive/60 bg-destructive/5";
    case "completed":
      return "border-success/40 bg-success/5";
    case "current":
      return "border-primary/70 bg-primary/5";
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

function edgeColor(tone: EdgeTone): string {
  switch (tone) {
    case "active":
    case "selected":
      return "var(--primary)";
    case "completed":
      return "var(--success)";
    default:
      return "var(--muted-foreground)";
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
    placed.set(node.nodeId, { x: column * 300, y: row * 112 });
  }
  return placed;
}
