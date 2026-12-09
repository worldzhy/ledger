import { Loader2 } from "lucide-react";
import type { Dispatch, SetStateAction } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import type { DatasetWorkbench } from "@/features/dataset/use-dataset-workbench";
import { ReviewPanel } from "@/features/dataset/review-panel";
import { TaskTab } from "@/features/inspector/task-tab";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { TaskApprovalSection } from "@/features/run/task-approval-section";
import { ScriptDetail } from "@/features/scripts/script-detail";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import type { ArtifactPreview, DatasetRef } from "@/lib/generated";

export type InspectorTabKey = "approvals" | "task" | "preview" | "review";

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
  actionsDisabled: boolean;
  hasProject: boolean;
  task: {
    taskId: string | null;
    runId: string | null;
    tasksRevision: number;
    openRevision: number;
    onSelectTask: Dispatch<SetStateAction<string | null>>;
    onSelectRun: Dispatch<SetStateAction<string | null>>;
    onTasksChanged: () => void;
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
  review: {
    onOpenRun: (taskRunId: string) => void;
    onRetryTransform: (transformId: string) => void | Promise<void>;
  };
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
};

export function InspectorPanel({
  tabs,
  tab,
  onSelect,
  approvals,
  onDecide,
  actionsDisabled,
  hasProject,
  task,
  preview,
  review,
  onOpenScript,
  onPreviewDataset,
}: InspectorPanelProps) {
  const dict = useDictionary();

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
            <TaskApprovalSection
              disabled={actionsDisabled}
              tasksRevision={task.tasksRevision}
              hasProject={hasProject}
            />
          </div>
        ) : tab === "task" ? (
          <TaskTab
            taskId={task.taskId}
            runId={task.runId}
            tasksRevision={task.tasksRevision}
            openRevision={task.openRevision}
            onSelectTask={task.onSelectTask}
            onSelectRun={task.onSelectRun}
            onTasksChanged={task.onTasksChanged}
            disabled={actionsDisabled}
            onOpenScript={onOpenScript}
            onPreviewDataset={onPreviewDataset}
          />
        ) : tab === "review" ? (
          <ReviewPanel
            disabled={actionsDisabled}
            onOpenRun={review.onOpenRun}
            onRetryTransform={review.onRetryTransform}
          />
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
