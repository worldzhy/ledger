import { useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { DagPanel } from "@/features/run/dag-panel";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

/**
 * The inspector's dag tab: pick a deliverable task and render its graph.
 *
 * Task selection lives in the task list inside the conversation body, which the
 * inspector cannot see, so the tab resolves its own task: every deliverable
 * task, newest first, with the first one selected. A task without a finalized
 * DAG falls back to the panel's empty state.
 */
export function DagTab({
  disabled,
  onOpenScript,
  onPreviewDataset,
}: {
  disabled: boolean;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().inspector;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [taskId, setTaskId] = useState<string | null>(null);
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
        setTaskId((current) =>
          current && deliverable.some((row) => row.taskId === current) ? current : (deliverable[0]?.taskId ?? null),
        );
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
        onChange={(event) => setTaskId(event.target.value)}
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
