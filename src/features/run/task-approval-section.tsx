import { useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { TaskApprovalPanel } from "@/features/run/task-approval-panel";
import { useDeliverableTasks } from "@/features/run/use-deliverable-tasks";

/** Task write-back approval with a selection independent from the Task panel. */
export function TaskApprovalSection({
  disabled,
  tasksRevision,
  hasProject,
}: {
  disabled: boolean;
  tasksRevision: number;
  hasProject: boolean;
}) {
  const [taskId, setTaskId] = useState<string | null>(null);
  const { tasks, refreshKey, error, clearError, refresh } = useDeliverableTasks(
    taskId,
    setTaskId,
    tasksRevision,
    hasProject,
  );
  const selectedTask = tasks.find((task) => task.taskId === taskId);
  const confirmed =
    selectedTask?.status === "deliverable" && selectedTask.dagDescriptionRevision === selectedTask.descriptionRevision;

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
        onChange={(event) => setTaskId(event.target.value)}
      >
        {tasks.map((task) => (
          <option key={task.taskId} value={task.taskId}>
            {task.name}
          </option>
        ))}
      </select>
      {taskId && confirmed && (
        <TaskApprovalPanel taskId={taskId} refreshKey={refreshKey} disabled={disabled} onDone={refresh} />
      )}
    </div>
  );
}
