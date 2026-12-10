import { Loader2 } from "lucide-react";
import type { Dispatch, SetStateAction } from "react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import type { DatasetWorkbench } from "@/features/dataset/use-dataset-workbench";
import { TaskTab } from "@/features/inspector/task-tab";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { RunDiffPanel, type RunComparison } from "@/features/run/run-diff-panel";
import { ScriptDetail } from "@/features/scripts/script-detail";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import type { ArtifactPreview, DatasetRef, DiffAttempt } from "@/lib/generated";

export type InspectorTabKey = "task" | "preview";

export type InspectorTab = {
  key: InspectorTabKey;
  label: string;
  icon: React.ReactNode;
};

export type InspectorPanelProps = {
  tabs: InspectorTab[];
  tab: InspectorTabKey;
  onSelect: (tab: InspectorTabKey) => void;
  actionsDisabled: boolean;
  task: {
    taskId: string | null;
    runId: string | null;
    tasksRevision: number;
    openRevision: number;
    onSelectTask: Dispatch<SetStateAction<string | null>>;
    onSelectRun: Dispatch<SetStateAction<string | null>>;
    onCompareRuns: (comparison: RunComparison) => void;
    onTasksChanged: () => void;
  };
  preview: {
    workbench: DatasetWorkbench;
    script: ScriptSelection | null;
    runComparison: RunComparison | null;
    runDiff: (left: DatasetRef, right: DatasetRef, keyColumns: string[]) => Promise<DiffAttempt>;
    artifact: ArtifactPreview | null;
    error: string | null;
    loading: boolean;
    diffArtifact: ArtifactPreview | null;
    diffError: string | null;
    onToggle: (path: string, contentHash?: string) => void;
    onClear: () => void;
    onClearDiff: () => void;
  };
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
};

export function InspectorPanel({
  tabs,
  tab,
  onSelect,
  actionsDisabled,
  task,
  preview,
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
        {tab === "task" ? (
          <TaskTab
            taskId={task.taskId}
            runId={task.runId}
            tasksRevision={task.tasksRevision}
            openRevision={task.openRevision}
            onSelectTask={task.onSelectTask}
            onSelectRun={task.onSelectRun}
            onCompareRuns={task.onCompareRuns}
            onTasksChanged={task.onTasksChanged}
            disabled={actionsDisabled}
            onOpenScript={onOpenScript}
            onPreviewDataset={onPreviewDataset}
          />
        ) : preview.script ? (
          <ScriptDetail selection={preview.script} />
        ) : preview.runComparison ? (
          <RunDiffPanel comparison={preview.runComparison} onRunDiff={preview.runDiff} />
        ) : preview.loading ? (
          <div className="flex items-center gap-2 rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" />
            {dict.inspector.loadingPreview}
          </div>
        ) : preview.diffArtifact ? (
          <ArtifactPreviewPanel preview={preview.diffArtifact} />
        ) : preview.artifact ? (
          <ArtifactPreviewPanel preview={preview.artifact} />
        ) : preview.workbench.preview ? (
          <ArtifactPreviewPanel preview={preview.workbench.preview.value} />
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
