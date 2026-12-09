import { useCallback, useEffect, useRef, useState } from "react";
import { Archive, ClipboardList, MoreVertical, Pin, PinOff, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";

/**
 * Left-pane task list after the ADR-028 task-model migration.
 *
 * Renders `TaskDto` rows as Task navigation with compact status metadata.
 * Pin, archive and delete stay in the row's action menu.
 */
export function TasksCard({
  projectDir,
  disabled,
  refreshKey,
  selectedTaskId,
  onOpenTask,
}: {
  projectDir: string | null;
  disabled: boolean;
  refreshKey?: number;
  selectedTaskId: string | null;
  onOpenTask: (taskId: string) => void;
}) {
  const dict = useDictionary().run.tasks;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [actionsTaskId, setActionsTaskId] = useState<string | null>(null);
  const actionsRef = useRef<HTMLDivElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!actionsTaskId) return;
    const handleMouseDown = (event: MouseEvent) => {
      if (!actionsRef.current?.contains(event.target as Node)) {
        setActionsTaskId(null);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setActionsTaskId(null);
      }
    };
    document.addEventListener("mousedown", handleMouseDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleMouseDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [actionsTaskId]);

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

  const renderTask = (task: TaskDto) => {
    const archived = task.status === "archived";
    const selected = task.taskId === selectedTaskId;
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
        className={`rounded-md ${selected ? "bg-accent" : actionsOpen ? "bg-accent/40" : "hover:bg-accent/40"}`}
      >
        <div className="flex min-w-0 items-center">
          <button
            type="button"
            aria-current={selected ? "page" : undefined}
            className="min-w-0 flex-1 rounded-md px-2 py-2 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            disabled={disabled || busy}
            onClick={() => onOpenTask(task.taskId)}
          >
            {content}
          </button>
          <div ref={actionsOpen ? actionsRef : undefined} className="relative flex shrink-0 items-center pr-1">
            <Button
              size="icon"
              variant={actionsOpen ? "secondary" : "ghost"}
              className="size-6 text-muted-foreground"
              title={`${dict.moreActions}「${task.name}」`}
              aria-label={`${dict.moreActions}「${task.name}」`}
              aria-haspopup="menu"
              aria-expanded={actionsOpen}
              aria-controls={`task-actions-${task.taskId}`}
              disabled={disabled || busy}
              onClick={() => {
                setActionsTaskId((current) => (current === task.taskId ? null : task.taskId));
              }}
            >
              <MoreVertical className="size-3.5" />
            </Button>
            {actionsOpen && (
              <div
                id={`task-actions-${task.taskId}`}
                role="menu"
                aria-label={`${dict.moreActions}「${task.name}」`}
                className="absolute right-1 top-full z-50 mt-1 w-32 rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
              >
                {!archived && (
                  <>
                    <Button
                      role="menuitem"
                      size="sm"
                      variant="ghost"
                      className="w-full justify-start px-2"
                      disabled={disabled || busy}
                      onClick={() => void togglePinned(task)}
                    >
                      {task.pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
                      {task.pinned ? dict.unpin : dict.pin}
                    </Button>
                    <Button
                      role="menuitem"
                      size="sm"
                      variant="ghost"
                      className="w-full justify-start px-2"
                      disabled={disabled || busy}
                      onClick={() => void archive(task)}
                    >
                      <Archive className="size-3" />
                      {dict.archive}
                    </Button>
                  </>
                )}
                <Button
                  role="menuitem"
                  size="sm"
                  variant="ghost"
                  className="w-full justify-start px-2 text-destructive hover:text-destructive"
                  disabled={disabled || busy}
                  onClick={() => void remove(task.taskId)}
                >
                  <Trash2 className="size-3" />
                  {dict.deleteAria}
                </Button>
              </div>
            )}
          </div>
        </div>
      </li>
    );
  };

  const pinnedTasks = tasks.filter((task) => task.pinned);
  const unpinnedTasks = tasks.filter((task) => !task.pinned);

  return (
    <div className="space-y-3 pb-1">
      {error && <ErrorNotice variant="compact" message={error} />}

      {pinnedTasks.length > 0 && (
        <section aria-label={dict.pinned}>
          <h2 className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">{dict.pinned}</h2>
          <ul className="space-y-0.5">{pinnedTasks.map(renderTask)}</ul>
        </section>
      )}

      <section
        aria-label={dict.tasks}
        className={pinnedTasks.length > 0 ? "border-t border-border/60 pt-3" : undefined}
      >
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
