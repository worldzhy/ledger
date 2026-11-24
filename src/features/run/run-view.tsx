import { CheckCircle2, Play, XCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Textarea } from "@/components/ui/textarea";
import { ViewShell } from "@/features/shell/view-shell";
import type { AppSnapshot, RepeatableTask, RunRecord } from "@/lib/generated";
import { formatTime, limitSummary } from "@/lib/labels";

import { RunRecordView } from "./run-record-view";
import { TasksCard } from "./tasks-card";

export function RunView({
  snapshot,
  activeRun,
  command,
  allowNetwork,
  disabled,
  onCommandChange,
  onAllowNetworkChange,
  onExecute,
  onRestore,
  onSelectRun,
  onRunTask,
}: {
  snapshot: AppSnapshot;
  activeRun: RunRecord | null;
  command: string;
  allowNetwork: boolean;
  disabled: boolean;
  onCommandChange: (value: string) => void;
  onAllowNetworkChange: (value: boolean) => void;
  onExecute: () => void;
  onRestore: (runId: string) => void;
  onSelectRun: (run: RunRecord) => void;
  onRunTask: (task: RepeatableTask) => void;
}) {
  return (
    <ViewShell
      side={
        <>
          {!snapshot.workspace && (
            <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
              还没有打开项目，请先在“项目”页选择或添加项目。
            </p>
          )}

          {snapshot.runs.length > 1 && (
            <Card className="h-fit">
              <CardHeader className="space-y-1">
                <CardTitle className="text-sm">最近运行</CardTitle>
                <CardDescription>记录保存在 .ledger/runs。</CardDescription>
              </CardHeader>
              <CardContent className="space-y-1">
                {snapshot.runs.map((run) => (
                  <button
                    key={run.id}
                    type="button"
                    className="w-full rounded-md px-2 py-2 text-left text-xs hover:bg-accent"
                    onClick={() => onSelectRun(run)}
                  >
                    <span className="flex items-center gap-1.5">
                      {run.exitCode === 0 && !run.timedOut ? (
                        <CheckCircle2 className="size-3.5 shrink-0 text-success" />
                      ) : (
                        <XCircle className="size-3.5 shrink-0 text-destructive" />
                      )}
                      <span className="truncate font-mono">{run.id}</span>
                      {run.verification && !run.verification.passed && <Badge variant="destructive">不可信</Badge>}
                    </span>
                    <span className="mt-0.5 block truncate text-muted-foreground">{run.command}</span>
                    <span className="block text-[11px] text-muted-foreground">{formatTime(run.startedAt)}</span>
                  </button>
                ))}
              </CardContent>
            </Card>
          )}
        </>
      }
      main={
        <div className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle>执行</CardTitle>
              <CardDescription>
                执行期默认无网络；需要联网时在本次运行显式开启。每次执行前对整个工作区做快照，检测到 Python
                清单时先自动装配依赖。
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              <Textarea
                value={command}
                onChange={(event) => onCommandChange(event.target.value)}
                placeholder="例如：python3 -c &quot;print('hello')&quot;"
                disabled={disabled}
                spellCheck={false}
              />
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
                <span className="flex flex-wrap items-center gap-3">
                  <span>
                    {limitSummary(snapshot.limits)} · 工作区 {snapshot.workspace ?? "未选择"}
                  </span>
                  <label className="flex items-center gap-1.5">
                    <input
                      type="checkbox"
                      className="size-3.5 accent-foreground"
                      checked={allowNetwork}
                      onChange={(event) => onAllowNetworkChange(event.target.checked)}
                      disabled={disabled}
                    />
                    本次运行允许联网
                  </label>
                </span>
                <Button
                  size="sm"
                  onClick={onExecute}
                  disabled={
                    disabled ||
                    !snapshot.workspace ||
                    snapshot.selfCheck?.passed !== true ||
                    command.trim().length === 0
                  }
                >
                  <Play />
                  运行
                </Button>
              </div>
              {!snapshot.selectedEngine && (
                <p className="text-xs text-muted-foreground">先选择容器引擎，并准备执行环境。</p>
              )}
              {snapshot.selectedEngine && snapshot.selfCheck?.passed !== true && (
                <p className="text-xs text-muted-foreground">环境自检通过后才能执行命令。</p>
              )}
            </CardContent>
          </Card>

          <TasksCard record={activeRun} workspace={snapshot.workspace ?? null} disabled={disabled} onRun={onRunTask} />

          {activeRun && <RunRecordView record={activeRun} disabled={disabled} onRestore={onRestore} />}
        </div>
      }
    />
  );
}
