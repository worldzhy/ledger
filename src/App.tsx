import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  CheckCircle2,
  FolderOpen,
  Loader2,
  Play,
  XCircle,
} from "lucide-react";

import { RunRecordView } from "@/components/run-record-view";
import { ConversationView } from "@/components/conversation-view";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Textarea } from "@/components/ui/textarea";
import type {
  AppSnapshot,
  EngineCandidate,
  EngineKind,
  RunRecord,
} from "@/lib/generated";
import { api } from "@/lib/api";
import {
  engineLabel,
  formatBytes,
  formatTime,
  limitSummary,
  stepLabel,
} from "@/lib/labels";

const DEFAULT_COMMAND = "python3 --version";

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [activeRun, setActiveRun] = useState<RunRecord | null>(null);
  const [command, setCommand] = useState(DEFAULT_COMMAND);
  const [allowNetwork, setAllowNetwork] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [view, setView] = useState<"run" | "chat">("run");

  const perform = useCallback(
    async (
      label: string,
      action: () => Promise<AppSnapshot | RunRecord>,
    ) => {
      setBusy(label);
      setError(null);
      setNotice(null);
      try {
        const result = await action();
        if (isRunRecord(result)) {
          const next = await api.snapshot();
          setSnapshot(next);
          setActiveRun(result);
        } else {
          setSnapshot(result);
          if (result.runs.length > 0) {
            setActiveRun((current) => current ?? result.runs[0]);
          }
        }
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const next = await api.snapshot();
        if (!cancelled) {
          setSnapshot(next);
          setActiveRun(next.runs[0] ?? null);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(String(caught));
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const refresh = useCallback(async () => {
    setBusy("正在探测容器引擎");
    setError(null);
    try {
      const next = await api.snapshot();
      setSnapshot(next);
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const pickWorkspace = useCallback(async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: "选择工作区目录",
      });
      if (typeof selected === "string") {
        await perform("正在载入工作区", () => api.setWorkspace(selected));
      }
    } catch (caught) {
      setError(String(caught));
    }
  }, [perform]);

  const execute = useCallback(() => {
    if (!snapshot?.workspace) {
      return;
    }
    const workspace = snapshot.workspace;
    void perform("正在执行命令", () =>
      api.run({
        workspace,
        command,
        network: allowNetwork ? "enabled" : "disabled",
        limits: snapshot.limits,
      }),
    );
  }, [allowNetwork, command, perform, snapshot]);

  const restore = useCallback((runId: string) => {
    void (async () => {
      setBusy("正在恢复快照");
      setError(null);
      setNotice(null);
      try {
        const next = await api.restoreSnapshot(runId);
        setSnapshot(next);
        setActiveRun(
          next.runs.find((run) => run.id === runId) ?? next.runs[0] ?? null,
        );
        setNotice(`已恢复到运行 ${runId} 之前的工作区状态。`);
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    })();
  }, []);

  const disabled = busy !== null;

  return (
    <div className="min-h-screen bg-background">
      <header className="border-b bg-card/60">
        <div className="mx-auto flex max-w-5xl items-center justify-between px-6 py-4">
          <div className="flex items-baseline gap-3">
            <span className="text-base font-semibold tracking-tight">ledger</span>
            <span className="text-xs text-muted-foreground">数据工作区</span>
          </div>
          <nav className="flex items-center gap-1">
            <Button
              size="sm"
              variant={view === "run" ? "secondary" : "ghost"}
              onClick={() => setView("run")}
            >
              执行
            </Button>
            <Button
              size="sm"
              variant={view === "chat" ? "secondary" : "ghost"}
              onClick={() => setView("chat")}
            >
              会话
            </Button>
          </nav>
          <div className="flex items-center gap-3 text-xs text-muted-foreground">
            {busy && (
              <span className="flex items-center gap-1.5">
                <Loader2 className="size-3.5 animate-spin" />
                {busy}
              </span>
            )}
            {snapshot && (
              <Badge variant="outline">执行期默认离线</Badge>
            )}
          </div>
        </div>
      </header>

      <main className="mx-auto max-w-5xl space-y-4 px-6 py-6">
        {error && (
          <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
            {error}
          </div>
        )}

        {notice && (
          <div className="rounded-md border border-success/40 bg-success/5 px-4 py-3 text-sm text-success">
            {notice}
          </div>
        )}

        {view === "chat" ? (
          loading ? (
            <p className="text-sm text-muted-foreground">正在读取会话…</p>
          ) : (
            <ConversationView
              workspace={snapshot?.workspace ?? null}
              disabled={disabled}
            />
          )
        ) : loading || !snapshot ? (
          <p className="text-sm text-muted-foreground">正在读取本机环境…</p>
        ) : (
          <>
            <div className="grid gap-4 lg:grid-cols-2">
              <EngineCard
                engines={snapshot.engines}
                selected={snapshot.selectedEngine}
                disabled={disabled}
                onRefresh={() => void refresh()}
                onSelect={(kind) =>
                  void perform("正在切换引擎", () => api.selectEngine(kind))
                }
              />
              <EnvironmentCard
                snapshot={snapshot}
                disabled={disabled}
                onPrepare={() =>
                  void perform("正在构建镜像并自检", () =>
                    api.prepareEnvironment(),
                  )
                }
              />
            </div>

            <WorkspaceCard
              snapshot={snapshot}
              disabled={disabled}
              onPick={() => void pickWorkspace()}
            />

            <Card>
              <CardHeader>
                <CardTitle>执行</CardTitle>
                <CardDescription>
                  执行期默认无网络；需要联网时在本次运行显式开启。每次执行前对整个工作区做快照，检测到 Python 清单时先自动装配依赖。
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-3">
                <Textarea
                  value={command}
                  onChange={(event) => setCommand(event.target.value)}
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
                        onChange={(event) => setAllowNetwork(event.target.checked)}
                        disabled={disabled}
                      />
                      本次运行允许联网
                    </label>
                  </span>
                  <Button
                    size="sm"
                    onClick={execute}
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
                  <p className="text-xs text-muted-foreground">
                    先选择容器引擎，并准备执行环境。
                  </p>
                )}
                {snapshot.selectedEngine && snapshot.selfCheck?.passed !== true && (
                  <p className="text-xs text-muted-foreground">
                    环境自检通过后才能执行命令。
                  </p>
                )}
              </CardContent>
            </Card>

            {activeRun && (
              <RunRecordView
                record={activeRun}
                disabled={disabled}
                onRestore={restore}
              />
            )}

            {snapshot.runs.length > 1 && (
              <Card>
                <CardHeader>
                  <CardTitle>最近运行</CardTitle>
                  <CardDescription>
                    记录保存在工作区的 .ledger/runs 目录。
                  </CardDescription>
                </CardHeader>
                <CardContent>
                  <ul className="divide-y rounded-md border">
                    {snapshot.runs.map((run) => (
                      <li key={run.id}>
                        <button
                          type="button"
                          className="flex w-full items-center justify-between gap-3 px-3 py-2 text-left text-xs hover:bg-accent"
                          onClick={() => setActiveRun(run)}
                        >
                          <span className="flex items-center gap-2">
                            {run.exitCode === 0 && !run.timedOut ? (
                              <CheckCircle2 className="size-3.5 text-success" />
                            ) : (
                              <XCircle className="size-3.5 text-destructive" />
                            )}
                            <span className="font-mono">{run.id}</span>
                          </span>
                          <span className="truncate text-muted-foreground">
                            {run.command}
                          </span>
                          <span className="shrink-0 text-muted-foreground">
                            {formatTime(run.startedAt)}
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                </CardContent>
              </Card>
            )}
          </>
        )}
      </main>
    </div>
  );
}

function EngineCard({
  engines,
  selected,
  disabled,
  onSelect,
  onRefresh,
}: {
  engines: EngineCandidate[];
  selected: EngineKind | null;
  disabled: boolean;
  onSelect: (kind: EngineKind) => void;
  onRefresh: () => void;
}) {
  return (
    <Card>
      <CardHeader>
        <div className="flex items-start justify-between gap-3">
          <div className="space-y-1">
            <CardTitle>容器引擎</CardTitle>
            <CardDescription>
              复用本机已安装的 Podman 或 Docker Desktop。
            </CardDescription>
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={onRefresh}
            disabled={disabled}
          >
            重新探测
          </Button>
        </div>
      </CardHeader>
      <CardContent className="space-y-2">
        {engines.map((candidate) => {
          const active = selected === candidate.kind;
          return (
            <div
              key={candidate.kind}
              className="flex items-center justify-between gap-3 rounded-md border px-3 py-2"
            >
              <div className="min-w-0 space-y-0.5">
                <div className="flex items-center gap-2 text-sm font-medium">
                  {engineLabel(candidate.kind)}
                  <Badge variant={candidate.available ? "secondary" : "outline"}>
                    {candidate.available ? candidate.version : "不可用"}
                  </Badge>
                  {active && <Badge variant="success">已选</Badge>}
                </div>
                <p className="break-words text-xs text-muted-foreground">
                  {candidate.detail.length > 0
                    ? candidate.detail
                    : "未提供更多信息"}
                </p>
              </div>
              <Button
                size="sm"
                variant={active ? "secondary" : "outline"}
                disabled={disabled || !candidate.available || active}
                onClick={() => onSelect(candidate.kind)}
              >
                {active ? "当前" : "使用"}
              </Button>
            </div>
          );
        })}
      </CardContent>
    </Card>
  );
}

function EnvironmentCard({
  snapshot,
  disabled,
  onPrepare,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onPrepare: () => void;
}) {
  const report = snapshot.selfCheck;
  return (
    <Card>
      <CardHeader>
        <div className="space-y-1">
          <CardTitle>执行环境</CardTitle>
          <CardDescription>
            构建基础镜像并运行能力自检，自检通过才标记就绪。
          </CardDescription>
        </div>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex items-center justify-between text-sm">
          <span className="text-muted-foreground">基础镜像</span>
          <span className="font-mono text-xs">{snapshot.baseImage}</span>
        </div>
        <div className="flex items-center justify-between text-sm">
          <span className="text-muted-foreground">镜像状态</span>
          {snapshot.imageReady ? (
            <Badge variant="secondary">已构建</Badge>
          ) : (
            <Badge variant="outline">未构建</Badge>
          )}
        </div>
        {snapshot.imageDigest && (
          <div className="flex items-center justify-between gap-3 text-sm">
            <span className="text-muted-foreground">镜像摘要</span>
            <span className="break-all font-mono text-xs">
              {snapshot.imageDigest}
            </span>
          </div>
        )}

        {report && (
          <div className="rounded-md border">
            <div className="flex items-center justify-between border-b px-3 py-2 text-sm">
              <div className="flex items-center gap-2">
                <span>能力自检</span>
                {report.passed ? (
                  <Badge variant="success">通过</Badge>
                ) : (
                  <Badge variant="destructive">未通过</Badge>
                )}
              </div>
              <span className="text-xs text-muted-foreground">
                {formatTime(report.checkedAt)}
              </span>
            </div>
            <ul className="divide-y">
              {report.steps.map((step) => (
                <li
                  key={step.id}
                  className="flex items-start gap-2 px-3 py-2 text-sm"
                >
                  {step.passed ? (
                    <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-success" />
                  ) : (
                    <XCircle className="mt-0.5 size-4 shrink-0 text-destructive" />
                  )}
                  <div className="min-w-0 space-y-0.5">
                    <div>{stepLabel(step.id)}</div>
                    <p className="break-words text-xs text-muted-foreground">
                      {step.detail}
                    </p>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}

        <Button
          size="sm"
          onClick={onPrepare}
          disabled={disabled || !snapshot.selectedEngine}
        >
          {snapshot.selfCheck?.passed ? "重新自检" : "准备执行环境"}
        </Button>
        {!snapshot.imageReady && (
          <p className="text-xs text-muted-foreground">
            首次准备会构建基础镜像并下载工具链，需要可访问包源。
          </p>
        )}
      </CardContent>
    </Card>
  );
}

function WorkspaceCard({
  snapshot,
  disabled,
  onPick,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onPick: () => void;
}) {
  const summary = snapshot.workspaceSummary;
  return (
    <Card>
      <CardHeader>
        <div className="space-y-1">
          <CardTitle>工作区</CardTitle>
          <CardDescription>
            工作区是容器唯一挂载点，运行记录写入 .ledger/runs。
          </CardDescription>
        </div>
      </CardHeader>
      <CardContent className="flex flex-wrap items-end justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="break-all font-mono text-sm">
            {snapshot.workspace ?? "尚未选择目录"}
          </div>
          {summary && (
            <p className="text-xs text-muted-foreground">
              {summary.fileCount} 个文件 · {formatBytes(summary.totalBytes)}
            </p>
          )}
        </div>
        <Button variant="outline" size="sm" onClick={onPick} disabled={disabled}>
          <FolderOpen />
          选择目录
        </Button>
      </CardContent>
    </Card>
  );
}

function isRunRecord(value: AppSnapshot | RunRecord): value is RunRecord {
  return "runDirectory" in value;
}
