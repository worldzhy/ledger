import { useEffect, useState, type Dispatch, type SetStateAction } from "react";

import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";

/**
 * Loads deliverable tasks for the approval tab and keeps the controlled
 * selection valid. A selected non-deliverable task remains visible while its
 * confirmation is stale, but the approval panel hides new preview controls.
 *
 * The selection update is a functional set-state: a task the user picked
 * while the list was still loading must never be overwritten by the fallback
 * to the newest deliverable task.
 */
export function useDeliverableTasks(
  taskId: string | null,
  onSelectTask: Dispatch<SetStateAction<string | null>>,
  revision = 0,
  hasProject = true,
) {
  const [rows, setRows] = useState<TaskDto[]>([]);
  const [refreshKey, setRefreshKey] = useState(0);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    if (!hasProject) {
      setRows([]);
      setError(null);
      onSelectTask(null);
      return;
    }
    void (async () => {
      try {
        const rows = await api.listTasks();
        if (cancelled) {
          return;
        }
        const deliverable = rows.filter((row) => row.status === "deliverable");
        setRows(rows);
        onSelectTask((current) =>
          current && rows.some((row) => row.taskId === current) ? current : (deliverable[0]?.taskId ?? null),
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
  }, [hasProject, refreshKey, revision]);

  return {
    tasks: rows.filter((row) => row.status === "deliverable" || row.taskId === taskId),
    refreshKey,
    error,
    clearError: () => setError(null),
    refresh: () => setRefreshKey((key) => key + 1),
  };
}
