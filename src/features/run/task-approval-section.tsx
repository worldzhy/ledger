import type { Dispatch, SetStateAction } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { TaskApprovalPanel } from "@/features/run/task-approval-panel";
import { useDeliverableTasks } from "@/features/run/use-deliverable-tasks";

/**
 * Task write-back approval inside the inspector's approvals tab.
 *
 * The selected task id is controlled by the parent and shared with the dag
 * tab: clicking a task's execute action in the left sidebar selects that task
 * here as well. Without a valid selection the newest deliverable task is used.
 */
export function TaskApprovalSection({
  taskId,
  onSelectTask,
  disabled,
}: {
  taskId: string | null;
  onSelectTask: Dispatch<SetStateAction<string | null>>;
  disabled: boolean;
}) {
  const { tasks, refreshKey, error, clearError, refresh } = useDeliverableTasks(onSelectTask);

  if (error) {
    return <ErrorNotice message={error} onDismiss={clearError} />;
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
      {taskId && <TaskApprovalPanel taskId={taskId} refreshKey={refreshKey} disabled={disabled} onDone={refresh} />}
    </div>
  );
}
