import { useEffect, useState } from "react";
import { Play, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { RepeatableTask, RunRecord } from "@/lib/generated";
import { networkLabel } from "@/lib/labels";

import { SaveTaskForm } from "./save-task-form";

export function TasksCard({
  record,
  projectDir,
  disabled,
  refreshKey,
  onRun,
}: {
  record: RunRecord | null;
  projectDir: string | null;
  disabled: boolean;
  refreshKey?: number;
  onRun: (task: RepeatableTask) => void;
}) {
  const labels = useDictionary().labels;
  const dict = useDictionary().run.tasks;
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!projectDir) {
      setTasks([]);
      return;
    }
    void (async () => {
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

  const savable =
    record !== null &&
    record.exitCode === 0 &&
    !record.timedOut &&
    (!record.verification || !record.verification.applicable || record.verification.passed);

  async function remove(id: string) {
    setBusy(true);
    setError(null);
    try {
      setTasks(await api.deleteTask(id));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-3 px-1 pb-1">
      {record ? (
        savable ? (
          <SaveTaskForm key={record.id} run={record} disabled={disabled || busy} onSaved={setTasks} />
        ) : (
          <p className="text-[11px] text-muted-foreground">{dict.notSavable}</p>
        )
      ) : tasks.length > 0 ? (
        <p className="text-[11px] text-muted-foreground">{dict.noRecordHint}</p>
      ) : null}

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
            {tasks.map((task) => (
              <li key={task.id} className="space-y-1.5 py-2 first:pt-1 last:pb-0">
                <div className="flex items-start gap-2">
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-xs font-medium" title={task.name}>
                        {task.name}
                      </span>
                      {task.analysis && (
                        <Badge variant="secondary" className="shrink-0 px-1.5 text-[10px]">
                          {task.analysis.requiresReview ? dict.requiresReview : dict.auto}
                        </Badge>
                      )}
                    </div>
                    <p className="truncate font-mono text-[10px] text-muted-foreground" title={task.command}>
                      {task.command}
                    </p>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    <Button
                      size="sm"
                      variant="outline"
                      className="h-6 gap-1 px-2 text-[11px]"
                      disabled={disabled || busy}
                      onClick={() => onRun(task)}
                    >
                      <Play className="size-3" />
                      {dict.rerun}
                    </Button>
                    <Button
                      size="icon"
                      variant="ghost"
                      className="size-6 text-muted-foreground"
                      title={`${dict.deleteAria}「${task.name}」`}
                      aria-label={`${dict.deleteAria}「${task.name}」`}
                      disabled={disabled || busy}
                      onClick={() => void remove(task.id)}
                    >
                      <Trash2 className="size-3" />
                    </Button>
                  </div>
                </div>
                <p className="text-[10px] text-muted-foreground">{networkLabel(labels, task.network)}</p>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
