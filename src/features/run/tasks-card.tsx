import { useCallback, useEffect, useState } from "react";
import { Archive, ClipboardList, MoreVertical, Pin, PinOff, Play, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { TaskApprovalPanel } from "@/features/run/task-approval-panel";
import { DagPanel } from "@/features/run/dag-panel";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

/**
 * Left-pane task list after the ADR-028 task-model migration.
 *
 * Renders `TaskDto` rows as session navigation with compact status metadata.
 * Execution expands in place; pin, archive and delete stay in the row's
 * secondary action disclosure. Session ids are read from the JSON `provenance`.
 */
export function TasksCard({
  projectDir,
  disabled,
  refreshKey,
  onOpenSession,
  onOpenScript,
  onPreviewDataset,
}: {
  projectDir: string | null;
  disabled: boolean;
  refreshKey?: number;
  onOpenSession: (sessionId: string) => void;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().run.tasks;
  const approvalDict = useDictionary().run.taskApproval;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [openTaskId, setOpenTaskId] = useState<string | null>(null);
  const [actionsTaskId, setActionsTaskId] = useState<string | null>(null);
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
      setActionsTaskId(null);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  async function togglePinned(task: TaskDto) {
    setBusy(true);
    setError(null);
    try {
      await api.setTaskPinned(task.taskId, !task.pinned);
      await refresh();
      setActionsTaskId(null);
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
      setActionsTaskId(null);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  function sessionIdOf(task: TaskDto): string | null {
    try {
      const spec = task.provenance ? JSON.parse(task.provenance) : null;
      if (spec && typeof spec.sessionId === "string") {
        return spec.sessionId;
      }
      return null;
    } catch {
      return null;
    }
  }

  const renderTask = (task: TaskDto) => {
    const sessionId = sessionIdOf(task);
    const archived = task.status === "archived";
    const executionOpen = openTaskId === task.taskId && task.status === "deliverable";
    const actionsOpen = actionsTaskId === task.taskId;
    const statusLabel =
      task.status === "deliverable"
        ? dict.statusDeliverable
        : task.status === "archived"
          ? dict.statusArchived
          : dict.statusExploring;
    const statusTone =
      task.status === "deliverable"
        ? "bg-success"
        : task.status === "archived"
          ? "bg-muted-foreground/40"
          : "bg-primary";
    const content = (
      <>
        <span className="block truncate text-sm font-medium" title={task.name}>
          {task.name}
        </span>
        <span className="mt-1 flex items-center gap-1.5 text-xs text-muted-foreground">
          <span className={`size-1.5 shrink-0 rounded-full ${statusTone}`} aria-hidden="true" />
          <span>{statusLabel}</span>
          <span aria-hidden="true">·</span>
          <time dateTime={task.createdAt}>{shortCreatedAt(task.createdAt)}</time>
        </span>
      </>
    );

    return (
      <li
        key={task.taskId}
        className={`rounded-md ${executionOpen || actionsOpen ? "bg-accent/40" : "hover:bg-accent/40"}`}
      >
        <div className="flex min-w-0 items-center">
          <div className="flex shrink-0 items-center pl-1">
            <Button
              size="icon"
              variant={actionsOpen ? "secondary" : "ghost"}
              className="size-6 text-muted-foreground"
              title={`${dict.moreActions}「${task.name}」`}
              aria-label={`${dict.moreActions}「${task.name}」`}
              aria-expanded={actionsOpen}
              aria-controls={`task-actions-${task.taskId}`}
              disabled={disabled || busy}
              onClick={() => {
                setActionsTaskId((current) => (current === task.taskId ? null : task.taskId));
                setOpenTaskId(null);
              }}
            >
              <MoreVertical className="size-3.5" />
            </Button>
          </div>
          {sessionId ? (
            <button
              type="button"
              className="min-w-0 flex-1 rounded-md px-2 py-2 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              disabled={disabled || busy}
              onClick={() => onOpenSession(sessionId)}
            >
              {content}
            </button>
          ) : (
            <div className="min-w-0 flex-1 px-2 py-2">{content}</div>
          )}
          <div className="flex shrink-0 items-center pr-1">
            {task.status === "deliverable" && (
              <Button
                size="icon"
                variant={executionOpen ? "secondary" : "ghost"}
                className="size-6 text-muted-foreground"
                title={`${approvalDict.execute}「${task.name}」`}
                aria-label={`${approvalDict.execute}「${task.name}」`}
                aria-expanded={executionOpen}
                aria-controls={`task-execution-${task.taskId}`}
                disabled={disabled || busy}
                onClick={() => {
                  setOpenTaskId((current) => (current === task.taskId ? null : task.taskId));
                  setActionsTaskId(null);
                }}
              >
                <Play className="size-3" />
              </Button>
            )}
          </div>
        </div>

        {actionsOpen && (
          <div
            id={`task-actions-${task.taskId}`}
            className="flex flex-wrap gap-1 border-t border-border/60 px-2 py-1.5"
          >
            {!archived && (
              <>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 px-2 text-[11px]"
                  disabled={disabled || busy}
                  onClick={() => void togglePinned(task)}
                >
                  {task.pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
                  {task.pinned ? dict.unpin : dict.pin}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 px-2 text-[11px]"
                  disabled={disabled || busy}
                  onClick={() => void archive(task)}
                >
                  <Archive className="size-3" />
                  {dict.archive}
                </Button>
              </>
            )}
            <Button
              size="sm"
              variant="ghost"
              className="h-6 px-2 text-[11px] text-destructive"
              disabled={disabled || busy}
              onClick={() => void remove(task.taskId)}
            >
              <Trash2 className="size-3" />
              {dict.deleteAria}
            </Button>
          </div>
        )}

        {executionOpen && (
          <div id={`task-execution-${task.taskId}`} className="border-t border-border/60 px-1 pb-1">
            <TaskApprovalPanel taskId={task.taskId} disabled={disabled || busy} onDone={() => void refresh()} />
            <DagPanel
              taskId={task.taskId}
              taskName={task.name}
              disabled={disabled || busy}
              onDone={() => void refresh()}
              onOpenScript={onOpenScript}
              onPreviewDataset={onPreviewDataset}
            />
          </div>
        )}
      </li>
    );
  };

  const pinnedTasks = tasks.filter((task) => task.pinned);
  const unpinnedTasks = tasks.filter((task) => !task.pinned);

  return (
    <div className="space-y-3 pb-1">
      {error && <ErrorNotice variant="compact" message={error} />}

      <section aria-label={dict.pinned}>
        <h2 className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">{dict.pinned}</h2>
        {pinnedTasks.length === 0 ? (
          <p className="px-2 py-2 text-xs text-muted-foreground">{dict.pinnedEmpty}</p>
        ) : (
          <ul className="space-y-0.5">{pinnedTasks.map(renderTask)}</ul>
        )}
      </section>

      <section aria-label={dict.tasks} className="border-t border-border/60 pt-3">
        <h2 className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">{dict.tasks}</h2>
        {unpinnedTasks.length === 0 ? (
          <div className="flex flex-col items-center gap-2 px-3 py-6 text-center text-muted-foreground">
            <ClipboardList className="size-5" aria-hidden="true" />
            <p className="text-xs">{dict.empty}</p>
          </div>
        ) : (
          <ul className="space-y-0.5">{unpinnedTasks.map(renderTask)}</ul>
        )}
      </section>
    </div>
  );
}

function shortCreatedAt(value: string): string {
  // ISO timestamps come back from the backend; keep the date + time head
  // without needing a date library.
  const match = value.match(/^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2})/);
  return match ? `${match[1]} ${match[2]}` : value;
}
