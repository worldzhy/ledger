import { useEffect, useState } from "react";
import { Play, Save, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { api } from "@/lib/api";
import type { RepeatableTask, RunRecord } from "@/lib/generated";
import { networkLabel } from "@/lib/labels";

export function TasksCard({
  record,
  workspace,
  disabled,
  onRun,
}: {
  record: RunRecord | null;
  workspace: string | null;
  disabled: boolean;
  onRun: (task: RepeatableTask) => void;
}) {
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!workspace) {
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
          setError(String(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [workspace]);

  const savable =
    record !== null &&
    record.exitCode === 0 &&
    !record.timedOut &&
    (!record.verification || record.verification.passed);

  async function save() {
    if (!record || name.trim().length === 0) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      setTasks(await api.saveTask(record.id, name.trim()));
      setName("");
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    setBusy(true);
    setError(null);
    try {
      setTasks(await api.deleteTask(id));
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>可重复任务</CardTitle>
        <CardDescription>
          把通过校验的成功运行固化为任务，保存在工作区的 .ledger/tasks.json，随时按原命令重跑。
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {savable && (
          <div className="flex flex-wrap items-center gap-2">
            <Input
              value={name}
              onChange={(event) => setName(event.target.value)}
              placeholder="任务名称，例如：月度对账"
              disabled={disabled || busy}
              className="max-w-xs"
            />
            <Button
              size="sm"
              variant="outline"
              disabled={disabled || busy || name.trim().length === 0}
              onClick={() => void save()}
            >
              <Save />
              固化为任务
            </Button>
          </div>
        )}

        {error && (
          <p className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive">
            {error}
          </p>
        )}

        {tasks.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            还没有已保存的任务。
          </p>
        ) : (
          <ul className="divide-y rounded-md border">
            {tasks.map((task) => (
              <li
                key={task.id}
                className="flex flex-wrap items-center justify-between gap-3 px-3 py-2 text-xs"
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-medium">{task.name}</span>
                    <Badge variant="outline">
                      {task.network === "enabled" ? "联网" : "离线"}
                    </Badge>
                  </div>
                  <div className="break-all font-mono text-muted-foreground">
                    {task.command}
                  </div>
                  <div className="text-muted-foreground">
                    来源运行 {task.originRunId} · {networkLabel(task.network)}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <Button
                    size="sm"
                    disabled={disabled || busy}
                    onClick={() => onRun(task)}
                  >
                    <Play />
                    重跑
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={disabled || busy}
                    onClick={() => void remove(task.id)}
                  >
                    <Trash2 />
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
