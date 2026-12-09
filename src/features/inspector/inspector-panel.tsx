import { Loader2 } from "lucide-react";
import type { Dispatch, SetStateAction } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import type { DatasetWorkbench } from "@/features/dataset/use-dataset-workbench";
import { ReviewPanel } from "@/features/dataset/review-panel";
import { DagTab } from "@/features/inspector/dag-tab";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { TaskApprovalSection } from "@/features/run/task-approval-section";
import { RunDetail } from "@/features/run/run-detail";
import { TraceCard } from "@/features/run/trace-card";
import { ScriptDetail } from "@/features/scripts/script-detail";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import type { ArtifactPreview, DatasetRef, RunRecord } from "@/lib/generated";

export type InspectorTabKey = "approvals" | "lineage" | "dag" | "preview" | "review" | "runs";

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
  lineage: { projectDir: string | null; refreshKey: string };
  dag: { taskId: string | null; onSelectTask: Dispatch<SetStateAction<string | null>> };
  runs: {
    list: RunRecord[];
    activeRunId: string | null;
    actionsDisabled: boolean;
    onOpen: (runId: string) => void;
    onClose: () => void;
    onRestore: (runId: string) => Promise<void>;
  };
  preview: {
    workbench: DatasetWorkbench;
    script: ScriptSelection | null;
    onCloseScript: () => void;
    artifact: ArtifactPreview | null;
    error: string | null;
    loading: boolean;
    diffArtifact: ArtifactPreview | null;
    diffError: string | null;
    onToggle: (path: string) => void;
    onClear: () => void;
    onClearDiff: () => void;
  };
  review: { onRetryTransform: (transformId: string) => void | Promise<void> };
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
};

export function InspectorPanel({
  tabs,
  tab,
  onSelect,
  approvals,
  onDecide,
  lineage,
  dag,
  runs,
  preview,
  review,
  onOpenScript,
  onPreviewDataset,
}: InspectorPanelProps) {
  const dict = useDictionary();
  const activeRun = runs.list.find((run) => run.id === runs.activeRunId) ?? null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-10 shrink-0 items-center gap-1 border-b px-2">
        {tabs.map((t) => (
          <Button
            key={t.key}
            size="sm"
            variant={tab === t.key ? "secondary" : "ghost"}
            className="relative h-7 w-7 p-0"
            title={t.label}
            onClick={() => onSelect(t.key)}
          >
            {t.icon}
            {t.count !== undefined && t.count > 0 && (
              <Badge variant="outline" className="absolute -right-1 -top-1 h-3.5 px-1 text-[9px] tabular-nums">
                {t.count > 99 ? "99+" : t.count}
              </Badge>
            )}
          </Button>
        ))}
      </header>
      <div
        className={
          tab === "preview" && preview.script
            ? "flex min-h-0 flex-1 flex-col overflow-hidden p-3"
            : "min-h-0 flex-1 overflow-y-auto p-3"
        }
      >
        {tab === "approvals" ? (
          <div className="space-y-2">
            {approvals.length === 0 ? (
              <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
                {dict.inspector.noApprovals}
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
                        {dict.inspector.allowOnce}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        className="h-6 text-xs"
                        onClick={() => void onDecide(approval.id, "deny")}
                      >
                        {dict.inspector.deny}
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
            <TaskApprovalSection taskId={dag.taskId} onSelectTask={dag.onSelectTask} disabled={runs.actionsDisabled} />
          </div>
        ) : tab === "lineage" ? (
          <TraceCard projectDir={lineage.projectDir} refreshKey={lineage.refreshKey} />
        ) : tab === "dag" ? (
          <DagTab
            taskId={dag.taskId}
            onSelectTask={dag.onSelectTask}
            disabled={runs.actionsDisabled}
            onOpenScript={onOpenScript}
            onPreviewDataset={onPreviewDataset}
          />
        ) : tab === "review" ? (
          <ReviewPanel
            disabled={runs.actionsDisabled}
            onOpenRun={runs.onOpen}
            onRetryTransform={review.onRetryTransform}
          />
        ) : tab === "runs" ? (
          activeRun ? (
            <RunDetail
              run={activeRun}
              disabled={runs.actionsDisabled}
              onBack={runs.onClose}
              onRestore={runs.onRestore}
              onPreview={preview.onToggle}
            />
          ) : runs.list.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.inspector.noRuns}</p>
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
                        {run.exitCode === null
                          ? dict.inspector.running
                          : run.timedOut
                            ? dict.inspector.timedOut
                            : `${dict.inspector.exitCode} ${run.exitCode}`}
                      </span>
                      <span className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
                        {run.taskId ? (
                          <span className="rounded bg-muted px-1 py-0.5 text-[9px]">{dict.inspector.taskRerun}</span>
                        ) : null}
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
        ) : preview.script ? (
          <ScriptDetail selection={preview.script} onClose={preview.onCloseScript} />
        ) : preview.loading ? (
          <div className="flex items-center gap-2 rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" />
            {dict.inspector.loadingPreview}
          </div>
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
            {dict.inspector.noPreview}
          </p>
        )}
      </div>
    </div>
  );
}
