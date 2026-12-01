import { useCallback, useEffect, useState } from "react";
import { Archive, MessagesSquare, Play, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { TaskApprovalPanel } from "@/features/run/task-approval-panel";
import { DagPanel } from "@/features/run/dag-panel";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";

/**
 * Left-pane task list after the ADR-028 task-model migration.
 *
 * Renders `TaskDto` rows with a status badge and createdAt short stamp; rows
 * expose "open session" (reads sessionId out of the JSON `analysisSpec`)
 * and an archive action for non-archived tasks. Delete is kept as trash.
 */
export function TasksCard({
  projectDir,
  disabled,
  refreshKey,
  onOpenSession,
}: {
  projectDir: string | null;
  disabled: boolean;
  refreshKey?: number;
  onOpenSession: (sessionId: string) => void;
}) {
  const dict = useDictionary().run.tasks;
  const approvalDict = useDictionary().run.taskApproval;
  const badgeDict = useDictionary().run.tasks;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [openTaskId, setOpenTaskId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (!projectDir) {
      setTasks([]);
      return;
    }
    try {
      setTasks(await api.listTasks());
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, [projectDir]);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    void (async () => {
      if (!projectDir) {
        setTasks([]);
        return;
      }
      try {
        const next = await api.listTasks();
        if (!cancelled) {
          setTasks(next);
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
  }, [projectDir, refreshKey]);

  async function archive(task: TaskDto) {
    setBusy(true);
    setError(null);
    try {
      await api.updateTaskStatus(task.taskId, "archived");
      await refresh();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    setBusy(true);
    setError(null);
    try {
      await api.deleteTask(id);
      await refresh();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  function sessionIdOf(task: TaskDto): string | null {
    try {
      const spec = task.analysisSpec ? JSON.parse(task.analysisSpec) : null;
      if (spec && typeof spec.sessionId === "string") {
        return spec.sessionId;
      }
      return null;
    } catch {
      return null;
    }
  }

  return (
    <div className="space-y-3 px-1 pb-1">
      {error && <ErrorNotice variant="compact" message={error} />}

      {tasks.length === 0 ? (
        <p className="rounded-md border border-dashed px-3 py-4 text-center text-[11px] text-muted-foreground">
          {dict.empty}
        </p>
      ) : (
        <div className="space-y-1">
          <p className="text-[11px] text-muted-foreground">
            {dict.savedCount.replace("{count}", String(tasks.length))}
          </p>
          <ul className="divide-y divide-border/70">
            {tasks.map((task) => {
              const sessionId = sessionIdOf(task);
              const archived = task.status === "archived";
              return (
                <li key={task.taskId} className="space-y-1.5 py-2 first:pt-1 last:pb-0">
                  <div className="flex items-start gap-2">
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-medium" title={task.name}>
                          {task.name}
                        </span>
                        <StatusBadge status={task.status} />
                      </div>
                      <p className="text-[10px] text-muted-foreground">{shortCreatedAt(task.createdAt)}</p>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {sessionId && (
                        <Button
                          size="sm"
                          variant="outline"
                          className="h-6 gap-1 px-2 text-[11px]"
                          disabled={disabled || busy}
                          onClick={() => onOpenSession(sessionId)}
                        >
                          <MessagesSquare className="size-3" />
                          {dict.openSession}
                        </Button>
                      )}
                      {task.status === "deliverable" && (
                        <Button
                          size="sm"
                          variant={openTaskId === task.taskId ? "secondary" : "outline"}
                          className="h-6 gap-1 px-2 text-[11px]"
                          disabled={disabled || busy}
                          onClick={() => setOpenTaskId((current) => (current === task.taskId ? null : task.taskId))}
                        >
                          <Play className="size-3" />
                          {approvalDict.execute}
                        </Button>
                      )}
                      {!archived && (
                        <Button
                          size="sm"
                          variant="ghost"
                          className="h-6 gap-1 px-2 text-[11px]"
                          disabled={disabled || busy}
                          title={`${dict.archive}「${task.name}」`}
                          onClick={() => void archive(task)}
                        >
                          <Archive className="size-3" />
                          {dict.archive}
                        </Button>
                      )}
                      <Button
                        size="icon"
                        variant="ghost"
                        className="size-6 text-muted-foreground"
                        title={`${dict.deleteAria}「${task.name}」`}
                        aria-label={`${dict.deleteAria}「${task.name}」`}
                        disabled={disabled || busy}
                        onClick={() => void remove(task.taskId)}
                      >
                        <Trash2 className="size-3" />
                      </Button>
                    </div>
                  </div>
                  {openTaskId === task.taskId && task.status === "deliverable" && (
                    <>
                      <TaskApprovalPanel
                        taskId={task.taskId}
                        disabled={disabled || busy}
                        onDone={() => void refresh()}
                      />
                      <DagPanel taskId={task.taskId} disabled={disabled || busy} onDone={() => void refresh()} />
                    </>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </div>
  );

  function StatusBadge({ status }: { status: string }) {
    const tone =
      status === "deliverable"
        ? "border-success/50 bg-success/10 text-success"
        : status === "archived"
          ? "border-border bg-muted/40 text-muted-foreground"
          : "border-primary/30 bg-primary/10 text-primary";
    const label =
      status === "deliverable"
        ? badgeDict.statusDeliverable
        : status === "archived"
          ? badgeDict.statusArchived
          : badgeDict.statusExploring;
    return (
      <Badge variant="secondary" className={`shrink-0 border px-1.5 text-[10px] ${tone}`}>
        {label}
      </Badge>
    );
  }
}

function shortCreatedAt(value: string): string {
  // ISO timestamps come back from the backend; keep the date + time head
  // without needing a date library.
  const match = value.match(/^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2})/);
  return match ? `${match[1]} ${match[2]}` : value;
}
