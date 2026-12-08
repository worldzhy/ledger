import { useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { DagPanel } from "@/features/run/dag-panel";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

/**
 * The inspector's dag tab: render the selected deliverable task's graph.
 *
 * The selected task id is controlled by the parent: clicking a task in the
 * left sidebar opens this tab with that task selected. When no
 * valid selection exists (first open, or the task left the deliverable state),
 * the tab falls back to the newest deliverable task.
 */
export function DagTab({
  taskId,
  onSelectTask,
  disabled,
  onOpenScript,
  onPreviewDataset,
}: {
  taskId: string | null;
  onSelectTask: (taskId: string | null) => void;
  disabled: boolean;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().inspector;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [refreshKey, setRefreshKey] = useState(0);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const rows = await api.listTasks();
        if (cancelled) {
          return;
        }
        const deliverable = rows.filter((row) => row.status === "deliverable");
        setTasks(deliverable);
        if (!taskId || !deliverable.some((row) => row.taskId === taskId)) {
          onSelectTask(deliverable[0]?.taskId ?? null);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [refreshKey]);

  if (error) {
    return <ErrorNotice message={error} onDismiss={() => setError(null)} />;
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
        onChange={(event) => onSelectTask(event.target.value)}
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
          taskName={tasks.find((task) => task.taskId === taskId)?.name ?? taskId}
          refreshKey={refreshKey}
          disabled={disabled}
          onDone={() => setRefreshKey((key) => key + 1)}
          onOpenScript={onOpenScript}
          onPreviewDataset={onPreviewDataset}
        />
      )}
    </div>
  );
}
