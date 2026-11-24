import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Loader2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConversationView } from "@/features/conversation/conversation-view";
import { RunView } from "@/features/run/run-view";
import type { AppSnapshot, RepeatableTask, RunRecord } from "@/lib/generated";
import { api } from "@/lib/api";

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
    async (label: string, action: () => Promise<AppSnapshot | RunRecord>) => {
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
            <span className="text-base font-semibold tracking-tight">
              ledger
            </span>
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
            {snapshot && <Badge variant="outline">执行期默认离线</Badge>}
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
          <RunView
            snapshot={snapshot}
            activeRun={activeRun}
            command={command}
            allowNetwork={allowNetwork}
            disabled={disabled}
            onCommandChange={setCommand}
            onAllowNetworkChange={setAllowNetwork}
            onExecute={execute}
            onRefresh={() => void refresh()}
            onSelectEngine={(kind) =>
              void perform("正在切换引擎", () => api.selectEngine(kind))
            }
            onPrepare={() =>
              void perform("正在构建镜像并自检", () => api.prepareEnvironment())
            }
            onPickWorkspace={() => void pickWorkspace()}
            onRestore={restore}
            onSelectRun={setActiveRun}
            onRunTask={runTask}
          />
        )}
      </main>
    </div>
  );
}

function isRunRecord(value: AppSnapshot | RunRecord): value is RunRecord {
  return "runDirectory" in value;
}
