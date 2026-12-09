import type { Dispatch, SetStateAction } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { DagPanel } from "@/features/run/dag-panel";
import { useDeliverableTasks } from "@/features/run/use-deliverable-tasks";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import type { DatasetRef } from "@/lib/generated";

/**
 * The inspector's dag tab: render the selected deliverable task's graph.
 *
 * The selected task id is controlled by the parent: clicking a task in the
 * left sidebar opens this tab with that task selected. Non-deliverable tasks
 * remain readable for run-history deep links. When no valid selection exists,
 * the tab falls back to the newest deliverable task.
 */
export function DagTab({
  taskId,
  runId,
  onSelectTask,
  onSelectRun,
  disabled,
  onOpenScript,
  onPreviewDataset,
}: {
  taskId: string | null;
  runId: string | null;
  onSelectTask: Dispatch<SetStateAction<string | null>>;
  onSelectRun: Dispatch<SetStateAction<string | null>>;
  disabled: boolean;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().inspector;
  const { tasks, refreshKey, error, clearError, refresh } = useDeliverableTasks(taskId, onSelectTask);
  const selectedTask = tasks.find((task) => task.taskId === taskId);

  if (error) {
    return <ErrorNotice message={error} onDismiss={clearError} />;
  }
  if (tasks.length === 0) {
    return <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.dagNoGraph}</p>;
  }
  return (
    <div className="space-y-2">
      <select
        className="h-8 w-full rounded-md border border-input bg-transparent px-2 text-xs"
        value={taskId ?? ""}
        disabled={disabled}
        onChange={(event) => {
          onSelectTask(event.target.value);
          onSelectRun(null);
        }}
      >
        {tasks.map((task) => (
          <option key={task.taskId} value={task.taskId}>
            {task.name}
          </option>
        ))}
      </select>
      {taskId && (
        <DagPanel
          taskId={taskId}
          taskName={selectedTask?.name ?? taskId}
          runId={runId}
          onSelectRun={onSelectRun}
          refreshKey={refreshKey}
          disabled={disabled || selectedTask?.status !== "deliverable"}
          onDone={refresh}
          onOpenScript={onOpenScript}
          onPreviewDataset={onPreviewDataset}
        />
      )}
    </div>
  );
}
