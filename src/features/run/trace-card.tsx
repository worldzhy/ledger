import { useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { api } from "@/lib/api";
import type { TraceGraph, TraceNode } from "@/lib/generated";
import { traceEdgeLabel } from "@/lib/labels";

const EDGE_LIMIT = 40;

export function TraceCard({
  workspace,
  refreshKey,
}: {
  workspace: string | null;
  refreshKey: string | null;
}) {
  const [graph, setGraph] = useState<TraceGraph | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!workspace) {
      setGraph(null);
      return;
    }
    setLoading(true);
    void (async () => {
      try {
        const next = await api.traceGraph();
        if (!cancelled) {
          setGraph(next);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(String(caught));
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
  }, [workspace, refreshKey]);

  const labels = new Map<string, TraceNode>(
    (graph?.nodes ?? []).map((node) => [node.id, node]),
  );
  const counts = (graph?.nodes ?? []).reduce(
    (total, node) => {
      total[node.kind] += 1;
      return total;
    },
    { toolCall: 0, run: 0, artifact: 0 },
  );

  return (
    <Card>
      <CardHeader>
        <CardTitle>依赖与产物溯源</CardTitle>
        <CardDescription>
          只读视图，由工具调用与运行记录生成。容器内进程对文件的读写无法观测，不在此图中。
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {error && (
          <p className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive">
            {error}
          </p>
        )}

        {!workspace ? (
          <p className="text-xs text-muted-foreground">
            选择工作区后显示观测到的数据流。
          </p>
        ) : loading && !graph ? (
          <p className="text-xs text-muted-foreground">
            正在读取工具调用与运行记录…
          </p>
        ) : !graph || graph.edges.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            还没有可观测的数据流。先发起一次会话或运行。
          </p>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant="outline">工具调用 {counts.toolCall}</Badge>
              <Badge variant="outline">运行 {counts.run}</Badge>
              <Badge variant="outline">文件 {counts.artifact}</Badge>
            </div>
            <ul className="divide-y rounded-md border">
              {graph.edges.slice(0, EDGE_LIMIT).map((edge, index) => (
                <li
                  key={`${edge.from}-${edge.to}-${edge.kind}-${index}`}
                  className="px-3 py-2 text-xs"
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge variant="secondary">
                      {traceEdgeLabel(edge.kind)}
                    </Badge>
                    <span className="break-all font-mono">
                      {labels.get(edge.from)?.label ?? edge.from}
                    </span>
                    <span className="text-muted-foreground">→</span>
                    <span className="break-all font-mono">
                      {labels.get(edge.to)?.label ?? edge.to}
                    </span>
                  </div>
                  <div className="mt-0.5 break-all text-muted-foreground">
                    {edge.detail}
                  </div>
                </li>
              ))}
            </ul>
            {graph.edges.length > EDGE_LIMIT && (
              <p className="text-xs text-muted-foreground">
                仅显示前 {EDGE_LIMIT} 条，共 {graph.edges.length} 条。
              </p>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}
