import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import {
  CheckCircle2,
  Circle,
  CircleX,
  Database,
  FileInput,
  Loader2,
  Maximize2,
  Workflow,
  ZoomIn,
  ZoomOut,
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
import { useDictionary } from "@/i18n/locale";
import type { DagGraphDto, DagProgressDto } from "@/lib/bindings";

type NodeStatus = "current" | "completed" | "failed" | "pending";
type EdgeTone = "active" | "completed" | "default" | "selected";

type DagNodeData = {
  nodeId: string;
  kind: string;
  label: string;
  status: NodeStatus;
  statusLabel: string;
  showNodeStatus: boolean;
  neighbor: boolean;
  dimmed: boolean;
};

type DagEdgeData = {
  tone: EdgeTone;
  dimmed: boolean;
};

export function DagGraph({
  graph,
  progress = null,
  graphKey,
  selectionResetKey,
  showNodeStatus = true,
}: {
  graph: DagGraphDto;
  progress?: DagProgressDto | null;
  graphKey: string;
  selectionResetKey: string;
  /** Definition-only graphs have no run state, so their nodes carry no status. */
  showNodeStatus?: boolean;
}) {
  const dict = useDictionary().inspector;
  const canvas = useRef<HTMLDivElement>(null);
  const [selected, setSelected] = useState<string | null>(null);

  useEffect(() => {
    setSelected(null);
  }, [selectionResetKey]);

  const completed = useMemo(() => new Set(progress?.completedNodes ?? []), [progress]);
  const failed = useMemo(() => new Set(progress?.failedNodes ?? []), [progress]);
  const outputs = useMemo(
    () => new Map((progress?.outputs ?? []).map((output) => [output.nodeId, output.output])),
    [progress],
  );

  const statusOf = useCallback(
    (nodeId: string): NodeStatus => {
      if (failed.has(nodeId)) return "failed";
      if (completed.has(nodeId)) return "completed";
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
      for (const edge of graph.edges) {
        if (edge.fromNode === selected) result.add(edge.toNode);
        if (edge.toNode === selected) result.add(edge.fromNode);
      }
    }
    return result;
  }, [graph, selected]);

  const nodes = useMemo<Node<DagNodeData>[]>(() => {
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
          showNodeStatus,
          neighbor: neighbors.has(node.nodeId),
          dimmed: selected !== null && selected !== node.nodeId && !neighbors.has(node.nodeId),
        },
        selected: selected === node.nodeId,
        draggable: false,
        connectable: false,
      };
    });
  }, [graph, neighbors, selected, showNodeStatus, statusOf, statusLabel]);

  const edges = useMemo<Edge<DagEdgeData>[]>(
    () =>
      graph.edges.map((edge) => {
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

  function handleNodesChange(changes: NodeChangeset<Node<DagNodeData>>) {
    for (const change of changes) {
      if (change.type !== "select") continue;
      setSelected((current) => {
        if (change.selected) return change.id;
        return current === change.id ? null : current;
      });
    }
  }

  return (
    <div
      ref={canvas}
      className="relative h-[clamp(320px,48vh,560px)] w-full overflow-hidden rounded-lg border bg-muted/20 shadow-inner"
    >
      <ReactFlow
        key={graphKey}
        forceColorMode="light"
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
            status={showNodeStatus ? statusLabel(statusOf(selected)) : null}
            output={outputs.get(selected)}
          />
        </div>
      )}
    </div>
  );
}

const NODE_TYPES = { dag: DagFlowNode };
const EDGE_TYPES = { dag: DagFlowEdge };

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
      {data.showNodeStatus && (
        <span className={`flex shrink-0 items-center gap-1 text-[10px] font-medium ${statusText(data.status)}`}>
          {statusIcon(data.status)}
          {data.statusLabel}
        </span>
      )}
      <Handle type="source" position={Position.Right} className="!size-1.5 !border-0 !bg-muted-foreground/60" />
    </div>
  );
}

function DagFlowEdge({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  markerEnd,
  animated,
  data,
}: EdgeProps<Edge<DagEdgeData>>) {
  const [path] = getSmoothStepPath({
    sourceX,
    sourceY,
    targetX,
    targetY,
    sourcePosition,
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
    if (!element) return;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    let previous = { width: 0, height: 0 };
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      if (width === 0 || height === 0 || (width === previous.width && height === previous.height)) return;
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
        onClick={() => void fitView({ padding: 0.18, maxZoom: 1 })}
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
  status: string | null;
  output: string | undefined;
}) {
  const dict = useDictionary().inspector;
  const found = graph.nodes.find((candidate) => candidate.nodeId === node);
  const upstream = graph.edges.filter((edge) => edge.toNode === node).map((edge) => edge.fromNode);
  const downstream = graph.edges.filter((edge) => edge.fromNode === node).map((edge) => edge.toNode);
  const script = graph.resources.scripts.find((candidate) => candidate.nodeId === node);
  const inputs = graph.resources.datasets.filter((dataset) => dataset.nodeId === node && dataset.role === "input");

  return (
    <div className="pointer-events-auto max-h-64 overflow-y-auto rounded-lg border bg-background/95 p-3 text-xs shadow-lg backdrop-blur">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate font-mono font-medium">{node}</p>
        {status && <p className="shrink-0 text-muted-foreground">{status}</p>}
      </div>
      <p className="mt-1 truncate text-muted-foreground">
        {found?.kind} · {found?.label}
      </p>
      <p className="mt-1 truncate text-muted-foreground">
        in: {upstream.join(", ") || "—"} · out: {downstream.join(", ") || "—"}
      </p>
      {inputs.length > 0 && (
        <div className="mt-2 space-y-1 border-t pt-2">
          {inputs.map((input, index) => (
            <p key={`${input.nodeId}-${input.name}-${index}`} className="break-all text-muted-foreground">
              {input.name}: <span className="font-mono">{JSON.stringify(input.datasetRef)}</span>
            </p>
          ))}
        </div>
      )}
      {script && (
        <pre className="mt-2 max-h-36 overflow-auto whitespace-pre-wrap rounded-md bg-muted/50 p-2 font-mono text-[11px]">
          {script.code}
        </pre>
      )}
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
  if (kind === "extract") return <FileInput className={className} />;
  if (kind === "transform") return <Workflow className={className} />;
  return <Database className={className} />;
}

function kindTone(kind: string): string {
  if (kind === "extract") return "bg-sky-500/10 text-sky-700 dark:text-sky-300";
  if (kind === "transform") return "bg-violet-500/10 text-violet-700 dark:text-violet-300";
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

// The stored graph is acyclic; the bounded relaxation also keeps malformed input from looping forever.
function positions(graph: DagGraphDto): Map<string, { x: number; y: number }> {
  const placed = new Map<string, { x: number; y: number }>();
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
    if (!changed) break;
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
