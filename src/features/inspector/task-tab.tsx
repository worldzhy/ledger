import { useCallback, useEffect, useState, type Dispatch, type SetStateAction } from "react";
import { Database, FileText, History, Network } from "lucide-react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Textarea } from "@/components/ui/textarea";
import { DagPanel } from "@/features/run/dag-panel";
import { DagResources } from "@/features/run/dag-resources";
import { TaskRunsPanel } from "@/features/run/task-runs-panel";
import { declaredScriptSelection, type ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import { api, commandError, errorMessage } from "@/lib/api";
import type { DagGraphDto, TaskDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

type TaskView = "description" | "dag" | "runs" | "resources";

type TaskDescriptionState = {
  editing: boolean;
  draft: string;
  baseDescription: string;
  baseRevision: number;
  saving: boolean;
  error: string | null;
  conflict: TaskDto | null;
};

function taskDescriptionState(task: TaskDto): TaskDescriptionState {
  return {
    editing: false,
    draft: task.description,
    baseDescription: task.description,
    baseRevision: task.descriptionRevision,
    saving: false,
    error: null,
    conflict: null,
  };
}

/** Task details with a shared stored-DAG projection for the DAG and resource views. */
export function TaskTab({
  taskId,
  runId,
  tasksRevision,
  openRevision,
  onSelectTask,
  onSelectRun,
  onTasksChanged,
  disabled,
  onOpenScript,
  onPreviewDataset,
}: {
  taskId: string | null;
  runId: string | null;
  tasksRevision: number;
  openRevision: number;
  onSelectTask: Dispatch<SetStateAction<string | null>>;
  onSelectRun: Dispatch<SetStateAction<string | null>>;
  onTasksChanged: () => void;
  disabled: boolean;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().inspector;
  const [tasks, setTasks] = useState<TaskDto[]>([]);
  const [graph, setGraph] = useState<DagGraphDto | null>(null);
  const [view, setView] = useState<TaskView>("description");
  const [refreshKey, setRefreshKey] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [graphError, setGraphError] = useState<string | null>(null);
  const [descriptionStates, setDescriptionStates] = useState<Record<string, TaskDescriptionState>>({});
  const selectedTask = tasks.find((task) => task.taskId === taskId) ?? null;
  const refresh = useCallback(() => setRefreshKey((current) => current + 1), []);
  const changeDescriptionState = useCallback((task: TaskDto, update: SetStateAction<TaskDescriptionState>) => {
    setDescriptionStates((current) => {
      const previous = current[task.taskId] ?? taskDescriptionState(task);
      return {
        ...current,
        [task.taskId]: typeof update === "function" ? update(previous) : update,
      };
    });
  }, []);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    void (async () => {
      try {
        const rows = await api.listTasks();
        if (cancelled) return;
        setTasks(rows);
        onSelectTask((current) =>
          current && rows.some((row) => row.taskId === current) ? current : (rows[0]?.taskId ?? null),
        );
      } catch (caught) {
        if (!cancelled) setError(errorMessage(caught));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [onSelectTask, refreshKey, tasksRevision]);

  useEffect(() => {
    let cancelled = false;
    setGraph(null);
    setGraphError(null);
    if (!taskId) return;
    void (async () => {
      try {
        const stored = await api.taskGraph(taskId);
        if (!cancelled) setGraph(stored);
      } catch (caught) {
        if (!cancelled) setGraphError(errorMessage(caught));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [taskId, refreshKey, tasksRevision]);

  useEffect(() => {
    setView("description");
  }, [taskId, openRevision]);

  useEffect(() => {
    if (runId) setView("runs");
  }, [runId]);

  useEffect(() => {
    if (!selectedTask) return;
    setDescriptionStates((current) => {
      const state = current[selectedTask.taskId] ?? taskDescriptionState(selectedTask);
      if (state.editing && state.draft !== state.baseDescription) return current;
      return {
        ...current,
        [selectedTask.taskId]: {
          ...state,
          draft: selectedTask.description,
          baseDescription: selectedTask.description,
          baseRevision: selectedTask.descriptionRevision,
          conflict: null,
        },
      };
    });
  }, [selectedTask]);

  function updateTask(updated: TaskDto) {
    setTasks((current) => current.map((task) => (task.taskId === updated.taskId ? updated : task)));
    onTasksChanged();
  }

  if (tasks.length === 0) {
    return error ? (
      <ErrorNotice message={error} onDismiss={() => setError(null)} />
    ) : (
      <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.taskNoTasks}</p>
    );
  }

  const archived = selectedTask?.status === "archived";
  const confirmationRequired =
    graph !== null && !archived && selectedTask?.dagDescriptionRevision !== selectedTask?.descriptionRevision;

  return (
    <div className="space-y-3">
      {error && <ErrorNotice message={error} onDismiss={() => setError(null)} />}
      <select
        className="h-8 w-full rounded-md border border-input bg-transparent px-2 text-xs"
        aria-label={dict.taskSelectLabel}
        value={taskId ?? ""}
        disabled={disabled}
        onChange={(event) => {
          onSelectTask(event.target.value);
          onSelectRun(null);
          setView("description");
        }}
      >
        {tasks.map((task) => (
          <option key={task.taskId} value={task.taskId}>
            {task.name}
          </option>
        ))}
      </select>

      {selectedTask && (
        <>
          <div className="flex gap-1 border-b pb-2" aria-label={dict.taskSelectLabel}>
            <ViewButton
              active={view === "description"}
              label={dict.taskViewDescription}
              icon={<FileText className="size-3.5" />}
              onClick={() => setView("description")}
            />
            <ViewButton
              active={view === "dag"}
              label={dict.taskViewDag}
              icon={<Network className="size-3.5" />}
              onClick={() => setView("dag")}
            />
            <ViewButton
              active={view === "runs"}
              label={dict.taskViewRuns}
              icon={<History className="size-3.5" />}
              onClick={() => setView("runs")}
            />
            <ViewButton
              active={view === "resources"}
              label={dict.taskViewResources}
              icon={<Database className="size-3.5" />}
              onClick={() => setView("resources")}
            />
          </div>

          {graphError && view !== "description" && (
            <ErrorNotice message={graphError} onDismiss={() => setGraphError(null)} />
          )}

          {view === "description" ? (
            <TaskDescription
              task={selectedTask}
              state={descriptionStates[selectedTask.taskId] ?? taskDescriptionState(selectedTask)}
              onStateChange={(update) => changeDescriptionState(selectedTask, update)}
              disabled={disabled}
              onSaved={updateTask}
            />
          ) : view === "dag" ? (
            <DagPanel
              taskId={selectedTask.taskId}
              graph={graph}
              disabled={disabled || archived}
              confirmationRequired={confirmationRequired}
              onConfirmDag={async () => {
                updateTask(await api.confirmTaskDag(selectedTask.taskId, selectedTask.descriptionRevision));
              }}
              onRunStarted={(run) => {
                onSelectRun(run.taskRunId);
                setView("runs");
                refresh();
              }}
            />
          ) : view === "runs" ? (
            <TaskRunsPanel
              taskId={selectedTask.taskId}
              graph={graph}
              runId={runId}
              onSelectRun={onSelectRun}
              refreshKey={refreshKey}
              disabled={disabled || archived}
              onDone={refresh}
            />
          ) : graph ? (
            <div className="rounded-lg border bg-card/40 p-3">
              <DagResources
                resources={graph.resources}
                selectedNodeId={null}
                onOpenScript={(script) =>
                  onOpenScript(
                    declaredScriptSelection({ taskId: selectedTask.taskId, name: selectedTask.name }, script),
                  )
                }
                onPreviewDataset={onPreviewDataset}
              />
            </div>
          ) : (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
              {dict.taskResourcesNoGraph}
            </p>
          )}
        </>
      )}
    </div>
  );
}

function ViewButton({
  active,
  label,
  icon,
  onClick,
}: {
  active: boolean;
  label: string;
  icon: React.ReactNode;
  onClick: () => void;
}) {
  return (
    <Button
      size="sm"
      variant={active ? "secondary" : "ghost"}
      className="h-7 gap-1.5 px-2.5 text-xs"
      aria-pressed={active}
      onClick={onClick}
    >
      {icon}
      {label}
    </Button>
  );
}

function TaskDescription({
  task,
  state,
  onStateChange,
  disabled,
  onSaved,
}: {
  task: TaskDto;
  state: TaskDescriptionState;
  onStateChange: (update: SetStateAction<TaskDescriptionState>) => void;
  disabled: boolean;
  onSaved: (task: TaskDto) => void;
}) {
  const dict = useDictionary().inspector;
  const archived = task.status === "archived";
  const { editing, draft, baseRevision, saving, error, conflict } = state;

  function beginEdit() {
    onStateChange({ ...taskDescriptionState(task), editing: true });
  }

  function cancel() {
    onStateChange(taskDescriptionState(task));
  }

  async function save(expectedRevision = baseRevision) {
    onStateChange((current) => ({ ...current, saving: true, error: null }));
    try {
      const updated = await api.updateTaskDescription(task.taskId, draft, expectedRevision);
      onStateChange((current) => ({
        ...current,
        draft: updated.description,
        baseDescription: updated.description,
        baseRevision: updated.descriptionRevision,
        conflict: null,
        editing: false,
      }));
      onSaved(updated);
    } catch (caught) {
      const command = commandError(caught);
      if (command.code !== "WRITE_CONFLICT") {
        onStateChange((current) => ({ ...current, error: command.message }));
        return;
      }
      try {
        const latest = (await api.listTasks()).find((candidate) => candidate.taskId === task.taskId);
        if (!latest) throw caught;
        onStateChange((current) => ({ ...current, conflict: latest }));
      } catch {
        onStateChange((current) => ({ ...current, error: command.message }));
      }
    } finally {
      onStateChange((current) => ({ ...current, saving: false }));
    }
  }

  async function retryWithLatest() {
    if (!conflict) return;
    const latest = conflict;
    onStateChange((current) => ({
      ...current,
      baseDescription: latest.description,
      baseRevision: latest.descriptionRevision,
      conflict: null,
    }));
    await save(latest.descriptionRevision);
  }

  if (!editing) {
    return (
      <section className="space-y-3 rounded-lg border bg-card/40 p-3">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-xs font-medium">{dict.taskViewDescription}</h2>
          {!archived && (
            <Button size="sm" variant="outline" className="h-7 px-2.5 text-xs" disabled={disabled} onClick={beginEdit}>
              {dict.taskDescriptionEdit}
            </Button>
          )}
        </div>
        {archived && <p className="text-xs text-muted-foreground">{dict.taskDescriptionArchived}</p>}
        {task.description.trim() ? (
          <div data-testid="task-description-preview" className="min-w-0 text-sm leading-6">
            <ReactMarkdown remarkPlugins={[remarkGfm]} components={MARKDOWN_COMPONENTS}>
              {task.description}
            </ReactMarkdown>
          </div>
        ) : (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            {dict.taskDescriptionEmpty}
          </p>
        )}
      </section>
    );
  }

  return (
    <section className="space-y-3 rounded-lg border bg-card/40 p-3">
      <Textarea
        aria-label={dict.taskDescriptionLabel}
        className="min-h-72 resize-y text-xs leading-5"
        value={draft}
        disabled={disabled || saving}
        onChange={(event) => onStateChange((current) => ({ ...current, draft: event.target.value }))}
      />
      {conflict && (
        <div role="alert" className="space-y-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-xs">
          <p className="font-medium text-amber-700 dark:text-amber-400">{dict.taskDescriptionConflictTitle}</p>
          <p className="text-muted-foreground">{dict.taskDescriptionConflictHint}</p>
          <p className="font-medium">{dict.taskDescriptionLatest}</p>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-md border bg-background/70 p-2 font-mono text-[11px]">
            {conflict.description}
          </pre>
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              variant="outline"
              className="h-7 text-xs"
              disabled={saving}
              onClick={() => void retryWithLatest()}
            >
              {dict.taskDescriptionRetryLatest}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-7 text-xs"
              disabled={saving}
              onClick={() => {
                onStateChange({ ...taskDescriptionState(conflict), editing: false });
                onSaved(conflict);
              }}
            >
              {dict.taskDescriptionAdoptLatest}
            </Button>
          </div>
        </div>
      )}
      {error && (
        <ErrorNotice message={error} onDismiss={() => onStateChange((current) => ({ ...current, error: null }))} />
      )}
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" className="h-7 text-xs" disabled={saving} onClick={cancel}>
          {dict.taskDescriptionCancel}
        </Button>
        <Button size="sm" className="h-7 text-xs" disabled={disabled || saving} onClick={() => void save()}>
          {saving ? dict.taskDescriptionSaving : dict.taskDescriptionSave}
        </Button>
      </div>
    </section>
  );
}

const MARKDOWN_COMPONENTS = {
  h1: ({ children }: { children?: React.ReactNode }) => <h1 className="mb-3 mt-4 text-lg font-semibold">{children}</h1>,
  h2: ({ children }: { children?: React.ReactNode }) => (
    <h2 className="mb-2 mt-4 text-base font-semibold">{children}</h2>
  ),
  h3: ({ children }: { children?: React.ReactNode }) => <h3 className="mb-2 mt-3 text-sm font-semibold">{children}</h3>,
  p: ({ children }: { children?: React.ReactNode }) => <p className="my-2">{children}</p>,
  ul: ({ children }: { children?: React.ReactNode }) => <ul className="my-2 list-disc pl-5">{children}</ul>,
  ol: ({ children }: { children?: React.ReactNode }) => <ol className="my-2 list-decimal pl-5">{children}</ol>,
  a: ({ children, href }: { children?: React.ReactNode; href?: string }) => (
    <a className="text-primary underline" href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
  ),
  code: ({ children }: { children?: React.ReactNode }) => (
    <code className="rounded bg-muted px-1 py-0.5 font-mono text-[0.9em]">{children}</code>
  ),
  pre: ({ children }: { children?: React.ReactNode }) => (
    <pre className="my-3 overflow-auto rounded-md bg-muted p-3 font-mono text-xs">{children}</pre>
  ),
  table: ({ children }: { children?: React.ReactNode }) => (
    <table className="my-3 w-full border-collapse text-left text-xs">{children}</table>
  ),
  th: ({ children }: { children?: React.ReactNode }) => <th className="border p-2 font-medium">{children}</th>,
  td: ({ children }: { children?: React.ReactNode }) => <td className="border p-2">{children}</td>,
  blockquote: ({ children }: { children?: React.ReactNode }) => (
    <blockquote className="my-3 border-l-2 pl-3 text-muted-foreground">{children}</blockquote>
  ),
};
