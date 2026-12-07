import { useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TransformRecord, TraceGraph, TraceNode } from "@/lib/generated";
import { traceEdgeLabel } from "@/lib/labels";

const EDGE_LIMIT = 40;
const TRANSFORM_LIMIT = 20;

type Copy = ReturnType<typeof useDictionary>["run"]["trace"];

function interpolate(template: string, vars: Record<string, string | number>): string {
  return Object.entries(vars).reduce((text, [key, value]) => text.replace(`{${key}}`, String(value)), template);
}

export function TraceCard({ projectDir, refreshKey }: { projectDir: string | null; refreshKey: string | null }) {
  const labels = useDictionary().labels;
  const dict = useDictionary().run.trace;
  const [graph, setGraph] = useState<TraceGraph | null>(null);
  const [transforms, setTransforms] = useState<TransformRecord[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!projectDir) {
      setGraph(null);
      setTransforms([]);
      return;
    }
    setLoading(true);
    void (async () => {
      try {
        const [nextGraph, nextTransforms] = await Promise.all([api.traceGraph(), api.listTransforms()]);
        if (!cancelled) {
          setGraph(nextGraph);
          setTransforms(nextTransforms);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [projectDir, refreshKey]);

  const nodes = new Map<string, TraceNode>((graph?.nodes ?? []).map((node) => [node.id, node]));
  const records = new Map(transforms.map((record) => [`transform:${record.transformId}`, record]));
  const transformNodes = (graph?.nodes ?? []).filter((node) => node.kind === "transform");
  const counts = (graph?.nodes ?? []).reduce(
    (total, node) => {
      total[node.kind] += 1;
      return total;
    },
    { toolCall: 0, run: 0, artifact: 0, transform: 0 },
  );

  return (
    <div className="space-y-3">
      <header className="space-y-1">
        <h2 className="text-sm font-medium">{dict.title}</h2>
        <p className="text-[11px] leading-relaxed text-muted-foreground">{dict.description}</p>
      </header>

      {error && <ErrorNotice variant="compact" message={error} />}

      {!projectDir ? (
        <EmptyTrace text={dict.emptySelect} />
      ) : loading && !graph ? (
        <EmptyTrace text={dict.emptyLoading} />
      ) : !graph || graph.nodes.length === 0 ? (
        <EmptyTrace text={dict.emptyRecords} />
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge variant="outline">
              {dict.badgeTransform} {counts.transform}
            </Badge>
            <Badge variant="outline">
              {dict.badgeRun} {counts.run}
            </Badge>
            <Badge variant="outline">
              {dict.badgeArtifact} {counts.artifact}
            </Badge>
            <Badge variant="outline">
              {dict.badgeToolCall} {counts.toolCall}
            </Badge>
          </div>

          {transformNodes.length > 0 && (
            <div className="space-y-3">
              {transformNodes.slice(0, TRANSFORM_LIMIT).map((transform) => (
                <TransformTrace
                  key={transform.id}
                  transform={transform}
                  record={records.get(transform.id)}
                  graph={graph}
                  nodes={nodes}
                  dict={dict}
                />
              ))}
              {transformNodes.length > TRANSFORM_LIMIT && (
                <p className="text-[11px] text-muted-foreground">
                  {interpolate(dict.truncatedTransform, { limit: TRANSFORM_LIMIT, total: transformNodes.length })}
                </p>
              )}
            </div>
          )}

          <details className="rounded-md border px-3 py-2" open={transformNodes.length === 0}>
            <summary className="cursor-pointer text-[11px] text-muted-foreground">
              {interpolate(dict.allEdges, { count: graph.edges.length })}
            </summary>
            <ul className="mt-2 divide-y">
              {graph.edges.slice(0, EDGE_LIMIT).map((edge, index) => (
                <li key={`${edge.from}-${edge.to}-${edge.kind}-${index}`} className="py-2 text-[11px]">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge variant="secondary">{traceEdgeLabel(labels, edge.kind)}</Badge>
                    <span className="break-all font-mono">{nodes.get(edge.from)?.label ?? edge.from}</span>
                    <span className="text-muted-foreground">→</span>
                    <span className="break-all font-mono">{nodes.get(edge.to)?.label ?? edge.to}</span>
                  </div>
                  <p className="mt-0.5 break-all text-muted-foreground">{edge.detail}</p>
                </li>
              ))}
            </ul>
            {graph.edges.length > EDGE_LIMIT && (
              <p className="pb-1 text-[11px] text-muted-foreground">
                {interpolate(dict.truncatedEdges, { limit: EDGE_LIMIT, total: graph.edges.length })}
              </p>
            )}
          </details>
        </>
      )}
    </div>
  );
}

function TransformTrace({
  transform,
  record,
  graph,
  nodes,
  dict,
}: {
  transform: TraceNode;
  record?: TransformRecord;
  graph: TraceGraph;
  nodes: Map<string, TraceNode>;
  dict: Copy;
}) {
  const formatTime = useFormatTime();
  const incoming = graph.edges.filter((edge) => edge.to === transform.id);
  const inputs = incoming
    .map((edge) => nodes.get(edge.from))
    .filter((node): node is TraceNode => node?.kind === "artifact" || node?.kind === "transform");
  const producerRun = incoming.map((edge) => nodes.get(edge.from)).find((node) => node?.kind === "run");
  const trigger = producerRun
    ? graph.edges.find((edge) => edge.to === producerRun.id && edge.kind === "triggered")
    : undefined;
  const triggerNode = trigger ? nodes.get(trigger.from) : undefined;
  const outputs = producerRun
    ? graph.edges
        .filter((edge) => edge.from === producerRun.id && (edge.kind === "produced" || edge.kind === "changed"))
        .map((edge) => nodes.get(edge.to))
        .filter((node): node is TraceNode => node?.kind === "artifact")
    : [];

  const outputPaths = new Set(outputs.map((node) => node.label));
  for (const path of [record?.resultRef, record?.evidenceRef]) {
    if (path && !outputPaths.has(path)) {
      outputs.push({ id: `declared:${path}`, kind: "artifact", label: path, detail: dict.declaredArtifact });
      outputPaths.add(path);
    }
  }

  const status = record?.status === "failed" ? dict.statusFailed : dict.statusSucceeded;
  const startedAt = record ? formatTime(record.startedAt) : null;

  return (
    <article className="space-y-3 rounded-md border p-3">
      <header className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <p className="break-all text-xs font-medium">{transform.label}</p>
          <p className="mt-0.5 text-[10px] text-muted-foreground">
            {record?.rowCount !== null && record?.rowCount !== undefined
              ? `${record.rowCount} ${dict.rowCountUnit}`
              : dict.rowCountFallback}
            {startedAt ? ` · ${startedAt}` : ""}
          </p>
        </div>
        <Badge variant={status === dict.statusSucceeded ? "secondary" : "destructive"} className="shrink-0">
          {status}
        </Badge>
      </header>

      <TraceStage title={dict.stageInputs}>
        {inputs.length > 0 ? <NodeList nodes={inputs} /> : <MutedText text={dict.inputsNone} />}
      </TraceStage>

      <TraceStage title={dict.stageRun}>
        {producerRun ? (
          <div className="space-y-0.5">
            <p className="break-all font-mono text-[11px]">{producerRun.label}</p>
            <MutedText text={producerRun.detail} />
            {triggerNode && <MutedText text={interpolate(dict.triggeredBy, { name: triggerNode.label })} />}
          </div>
        ) : (
          <MutedText text={dict.runNone} />
        )}
      </TraceStage>

      <TraceStage title={dict.stageOutputs}>
        {outputs.length > 0 ? <NodeList nodes={outputs} /> : <MutedText text={dict.outputsNone} />}
      </TraceStage>

      <TraceStage title={dict.stageReview}>
        <MutedText text={reviewText(transform, record, dict)} />
      </TraceStage>
    </article>
  );
}

function TraceStage({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="space-y-1 border-l pl-3">
      <h3 className="text-[10px] font-medium text-muted-foreground">{title}</h3>
      {children}
    </section>
  );
}

function NodeList({ nodes }: { nodes: TraceNode[] }) {
  return (
    <ul className="space-y-1">
      {nodes.map((node) => (
        <li key={node.id} className="min-w-0">
          <p className="break-all font-mono text-[11px]">{node.label}</p>
          {node.detail && <MutedText text={node.detail} />}
        </li>
      ))}
    </ul>
  );
}

function MutedText({ text }: { text: string }) {
  return <p className="break-all text-[10px] leading-relaxed text-muted-foreground">{text}</p>;
}

function EmptyTrace({ text }: { text: string }) {
  return <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{text}</p>;
}

function reviewText(transform: TraceNode, record: TransformRecord | undefined, dict: Copy): string {
  if (!record) {
    return transform.detail;
  }
  if (record.status === "failed") {
    return record.errorCode ? `${dict.reviewFailed} · ${record.errorCode}` : dict.reviewFailed;
  }
  if (!record.reviewCounts) {
    return dict.reviewNoReview;
  }
  const counts = record.reviewCounts;
  return interpolate(dict.reviewCounts, {
    pending: counts.reviewPending + counts.resolutionPending,
    accepted: counts.accepted,
    rejected: counts.rejected,
    resolved: counts.resolved,
  });
}
