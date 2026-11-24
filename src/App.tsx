import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Database, FolderKanban, Loader2, MessageSquare, Play, Settings2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConversationView } from "@/features/conversation/conversation-view";
import { DataView } from "@/features/data/data-view";
import { ProjectsView } from "@/features/projects/projects-view";
import { RunView } from "@/features/run/run-view";
import { SettingsView } from "@/features/settings/settings-view";
import { ViewShell } from "@/features/shell/view-shell";
import type { AppSnapshot, RepeatableTask, RunRecord } from "@/lib/generated";
import { api } from "@/lib/api";

const DEFAULT_COMMAND = "python3 --version";

const NAV = [
  { id: "projects" as const, label: "项目", icon: FolderKanban },
  { id: "chat" as const, label: "会话", icon: MessageSquare },
  { id: "data" as const, label: "数据", icon: Database },
  { id: "run" as const, label: "执行", icon: Play },
  { id: "settings" as const, label: "设置", icon: Settings2 },
];

type View = (typeof NAV)[number]["id"];

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [activeRun, setActiveRun] = useState<RunRecord | null>(null);
  const [command, setCommand] = useState(DEFAULT_COMMAND);
  const [allowNetwork, setAllowNetwork] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [view, setView] = useState<View>("projects");

  const perform = useCallback(async (label: string, action: () => Promise<AppSnapshot | RunRecord>) => {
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
  }, []);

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
        title: "选择项目目录",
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

  const runTask = useCallback(
    (task: RepeatableTask) => {
      if (!snapshot?.workspace) {
        return;
      }
      setCommand(task.command);
      setAllowNetwork(task.network === "enabled");
      void perform("正在执行任务", () =>
        api.run({
          workspace: snapshot.workspace ?? "",
          command: task.command,
          network: task.network,
          limits: snapshot.limits,
        }),
      );
    },
    [perform, snapshot],
  );

  const restore = useCallback((runId: string) => {
    void (async () => {
      setBusy("正在恢复快照");
      setError(null);
      setNotice(null);
      try {
        const next = await api.restoreSnapshot(runId);
        setSnapshot(next);
        setActiveRun(next.runs.find((run) => run.id === runId) ?? next.runs[0] ?? null);
        setNotice(`已恢复到运行 ${runId} 之前的工作区状态。`);
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    })();
  }, []);

  const disabled = busy !== null;
  const viewLabel = NAV.find((item) => item.id === view)?.label ?? "";

  return (
    <div className="flex h-screen overflow-hidden bg-background">
      <nav className="flex w-14 shrink-0 flex-col items-center gap-1 border-r bg-card/60 py-3">
        <span className="mb-2 grid size-8 place-items-center rounded-md bg-primary text-xs font-semibold text-primary-foreground">
          L
        </span>
        {NAV.map(({ id, label, icon: Icon }) => (
          <Button
            key={id}
            size="icon"
            variant={view === id ? "secondary" : "ghost"}
            title={label}
            aria-label={label}
            onClick={() => setView(id)}
          >
            <Icon />
          </Button>
        ))}
      </nav>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex h-12 shrink-0 items-center justify-between gap-4 border-b px-4">
          <div className="flex items-baseline gap-2">
            <span className="text-sm font-semibold tracking-tight">ledger</span>
            <span className="text-xs text-muted-foreground">{viewLabel}</span>
          </div>
          <div className="flex items-center gap-3 text-xs text-muted-foreground">
            {busy && (
              <span className="flex items-center gap-1.5">
                <Loader2 className="size-3.5 animate-spin" />
                {busy}
              </span>
            )}
            {snapshot && <Badge variant="outline">执行期默认离线</Badge>}
          </div>
        </header>

        {error && (
          <div className="shrink-0 border-b border-destructive/40 bg-destructive/5 px-4 py-2 text-sm text-destructive">
            {error}
          </div>
        )}
        {notice && (
          <div className="shrink-0 border-b border-success/40 bg-success/5 px-4 py-2 text-sm text-success">
            {notice}
          </div>
        )}

        <div className="min-h-0 flex-1">
          {view === "projects" ? (
            loading || !snapshot ? (
              <p className="p-6 text-sm text-muted-foreground">正在读取项目…</p>
            ) : (
              <ProjectsView
                snapshot={snapshot}
                disabled={disabled}
                onAdd={() => void pickWorkspace()}
                onOpen={(path) => void perform("正在打开项目", () => api.setWorkspace(path))}
                onRemove={(path) => void perform("正在移除项目", () => api.removeProject(path))}
              />
            )
          ) : view === "chat" ? (
            loading ? (
              <p className="p-6 text-sm text-muted-foreground">正在读取会话…</p>
            ) : (
              <ConversationView
                workspace={snapshot?.workspace ?? null}
                projects={snapshot?.projects ?? []}
                disabled={disabled}
                runs={snapshot?.runs ?? []}
                onSwitchProject={(path) => {
                  void (path
                    ? perform("正在切换项目", () => api.setWorkspace(path))
                    : perform("正在切换到临时项目", () => api.clearWorkspace()));
                }}
                onOpenRun={(runId) => {
                  const run = snapshot?.runs.find((item) => item.id === runId);
                  if (run) {
                    setActiveRun(run);
                    setView("run");
                  }
                }}
              />
            )
          ) : view === "data" ? (
            <DataView
              disabled={disabled}
              workspace={snapshot?.workspace ?? null}
              traceKey={snapshot?.runs[0]?.id ?? null}
            />
          ) : view === "settings" ? (
            loading || !snapshot ? (
              <p className="p-6 text-sm text-muted-foreground">正在读取设置…</p>
            ) : (
              <ViewShell
                main={
                  <SettingsView
                    snapshot={snapshot}
                    disabled={disabled}
                    onRefresh={() => void refresh()}
                    onSelectEngine={(kind) => void perform("正在切换引擎", () => api.selectEngine(kind))}
                    onPrepare={() => void perform("正在构建镜像并自检", () => api.prepareEnvironment())}
                  />
                }
              />
            )
          ) : loading || !snapshot ? (
            <p className="p-6 text-sm text-muted-foreground">正在读取本机环境…</p>
          ) : (
            <RunView
              snapshot={snapshot}
              activeRun={activeRun}
              command={command}
              allowNetwork={allowNetwork}
              disabled={disabled}
              onCommandChange={setCommand}
              onAllowNetworkChange={setAllowNetwork}
              onExecute={execute}
              onRestore={restore}
              onSelectRun={setActiveRun}
              onRunTask={runTask}
            />
          )}
        </div>

        <footer className="flex h-7 shrink-0 items-center justify-between gap-4 border-t bg-card/60 px-3 text-[11px] text-muted-foreground">
          <span className="truncate font-mono">{snapshot?.workspace ?? "临时项目"}</span>
          <span className="flex shrink-0 items-center gap-2">
            <span>{viewLabel}</span>
            <span>·</span>
            <span>{busy ?? "就绪"}</span>
          </span>
        </footer>
      </div>
    </div>
  );
}

function isRunRecord(value: AppSnapshot | RunRecord): value is RunRecord {
  return "runDirectory" in value;
}
