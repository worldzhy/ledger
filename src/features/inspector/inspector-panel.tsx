import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import type { DataWorkbench } from "@/features/data/use-data-workbench";
import { ReviewPanel } from "@/features/data/review-panel";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { RunDetail } from "@/features/run/run-detail";
import { TraceCard } from "@/features/run/trace-card";
import type { ArtifactPreview, RunRecord } from "@/lib/generated";

export type InspectorTabKey = "approvals" | "lineage" | "preview" | "review" | "runs";

export type InspectorTab = {
  key: InspectorTabKey;
  label: string;
  icon: React.ReactNode;
  count?: number;
};

export type InspectorPanelProps = {
  tabs: InspectorTab[];
  tab: InspectorTabKey;
  onSelect: (tab: InspectorTabKey) => void;
  approvals: { id: string; tool: string; summary: string }[];
  onDecide: (id: string, action: "allowOnce" | "deny") => Promise<void>;
  lineage: { workspace: string | null; refreshKey: string };
  runs: {
    list: RunRecord[];
    activeRunId: string | null;
    actionsDisabled: boolean;
    onOpen: (runId: string) => void;
    onClose: () => void;
    onRestore: (runId: string) => Promise<void>;
    onTaskSaved: () => void;
  };
  preview: {
    workbench: DataWorkbench;
    artifact: ArtifactPreview | null;
    error: string | null;
    diffArtifact: ArtifactPreview | null;
    diffError: string | null;
    onToggle: (path: string) => void;
    onClear: () => void;
    onClearDiff: () => void;
  };
  review: { onRetryAnalysis: (analysisId: string) => Promise<void> };
};

export function InspectorPanel({
  tabs,
  tab,
  onSelect,
  approvals,
  onDecide,
  lineage,
  runs,
  preview,
  review,
}: InspectorPanelProps) {
  const activeRun = runs.list.find((run) => run.id === runs.activeRunId) ?? null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-10 shrink-0 items-center gap-1 border-b px-2">
        {tabs.map((t) => (
          <Button
            key={t.key}
            size="sm"
            variant={tab === t.key ? "secondary" : "ghost"}
            className="h-7 gap-1 text-xs"
            onClick={() => onSelect(t.key)}
          >
            {t.icon}
            {t.label}
            {t.count !== undefined && t.count > 0 && (
              <Badge variant="outline" className="h-5 px-1 text-[10px] tabular-nums">
                {t.count > 99 ? "99+" : t.count}
              </Badge>
            )}
          </Button>
        ))}
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {tab === "approvals" ? (
          approvals.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
              暂无待审批的工具调用。agent 运行需要批准时会出现在这里。
            </p>
          ) : (
            <div className="space-y-2 text-xs">
              {approvals.map((approval) => (
                <div key={approval.id} className="rounded-md border p-2">
                  <p className="font-mono">{approval.tool}</p>
                  <p className="mt-1 text-muted-foreground">{approval.summary}</p>
                  <div className="mt-2 flex gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 text-xs"
                      onClick={() => void onDecide(approval.id, "allowOnce")}
                    >
                      允许一次
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 text-xs"
                      onClick={() => void onDecide(approval.id, "deny")}
                    >
                      拒绝
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )
        ) : tab === "lineage" ? (
          <TraceCard workspace={lineage.workspace} refreshKey={lineage.refreshKey} />
        ) : tab === "review" ? (
          <ReviewPanel
            disabled={runs.actionsDisabled}
            onOpenRun={runs.onOpen}
            onRetryAnalysis={review.onRetryAnalysis}
          />
        ) : tab === "runs" ? (
          activeRun ? (
            <RunDetail
              run={activeRun}
              disabled={runs.actionsDisabled}
              onBack={runs.onClose}
              onRestore={runs.onRestore}
              onPreview={preview.onToggle}
              onTaskSaved={runs.onTaskSaved}
            />
          ) : runs.list.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
              还没有命令执行记录。agent 或手动跑的命令会出现在这里。
            </p>
          ) : (
            <div className="space-y-1 text-xs">
              {runs.list.map((run) => {
                const success = run.exitCode === 0 && !run.timedOut;
                return (
                  <button
                    key={run.id}
                    type="button"
                    className={`w-full rounded-md border p-2 text-left hover:bg-accent ${
                      runs.activeRunId === run.id ? "border-primary bg-accent" : ""
                    }`}
                    onClick={() => runs.onOpen(run.id)}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span
                        className={`shrink-0 text-[10px] font-semibold ${success ? "text-success" : "text-destructive"}`}
                      >
                        {run.exitCode === null ? "运行中" : run.timedOut ? "超时" : `退出码 ${run.exitCode}`}
                      </span>
                      <span className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
                        {run.taskId ? <span className="rounded bg-muted px-1 py-0.5 text-[9px]">任务重跑</span> : null}
                        {run.durationMs.toLocaleString("zh-CN")} ms · {run.engine}
                      </span>
                    </div>
                    <p className="mt-1 break-all font-mono text-[11px]">{run.command}</p>
                    <p className="mt-0.5 truncate text-[10px] text-muted-foreground">{run.workingDirectory}</p>
                  </button>
                );
              })}
            </div>
          )
        ) : preview.diffArtifact ? (
          <ArtifactPreviewPanel preview={preview.diffArtifact} onClose={preview.onClearDiff} />
        ) : preview.artifact ? (
          <ArtifactPreviewPanel preview={preview.artifact} onClose={preview.onClear} />
        ) : preview.workbench.preview ? (
          <ArtifactPreviewPanel
            preview={preview.workbench.preview.value}
            onClose={() => void preview.workbench.closePreview()}
          />
        ) : preview.diffError ? (
          <ErrorNotice message={preview.diffError} onDismiss={preview.onClearDiff} />
        ) : preview.error ? (
          <ErrorNotice message={preview.error} onDismiss={preview.onClear} />
        ) : (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            点击文件、批次、查询或 Diff 结果来预览表格内容。
          </p>
        )}
      </div>
    </div>
  );
}
