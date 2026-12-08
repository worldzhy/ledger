import { useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { TaskApprovalPanel } from "@/features/run/task-approval-panel";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";

/**
 * Task write-back approval inside the inspector's approvals tab.
 *
 * The selected task id is controlled by the parent and shared with the dag
 * tab: clicking a task in the left sidebar selects that task here as well.
 * Without a valid selection the newest deliverable task is used.
 */
export function TaskApprovalSection({
  taskId,
  onSelectTask,
  disabled,
}: {
  taskId: string | null;
  onSelectTask: (taskId: string | null) => void;
  disabled: boolean;
}) {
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
    return null;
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
        <TaskApprovalPanel
          taskId={taskId}
          refreshKey={refreshKey}
          disabled={disabled}
          onDone={() => setRefreshKey((key) => key + 1)}
        />
      )}
    </div>
  );
}
