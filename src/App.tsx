import { useCallback, useEffect, useState } from "react";

import { ConversationView } from "@/features/conversation/conversation-view";
import type { SettingsTab } from "@/features/settings/settings-panel";
import type { AppSnapshot, RunRecord } from "@/lib/generated";
import { api, errorMessage } from "@/lib/api";

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [settingsTab, setSettingsTab] = useState<SettingsTab | null>(null);
  const [inspectorTab, setInspectorTab] = useState<string | null>("approvals");

  const perform = useCallback(async (label: string, action: () => Promise<AppSnapshot | RunRecord>) => {
    setBusy(label);
    setError(null);
    setNotice(null);
    try {
      const result = await action();
      if (isRunRecord(result)) {
        const next = await api.snapshot();
        setSnapshot(next);
      } else {
        setSnapshot(result);
      }
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const next = await api.snapshot();
        if (!cancelled) setSnapshot(next);
      } catch (caught) {
        if (!cancelled) setError(errorMessage(caught));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const disabled = busy !== null;

  return (
    <div className="relative flex h-screen overflow-hidden bg-background">
      {/* Error / notice banners */}
      {error && (
        <div className="pointer-events-none absolute left-0 right-0 top-0 z-40 border-b border-destructive/40 bg-destructive/5 px-4 py-2 text-sm text-destructive">
          {error}
        </div>
      )}
      {notice && (
        <div className="pointer-events-none absolute left-0 right-0 top-0 z-40 border-b border-success/40 bg-success/5 px-4 py-2 text-sm text-success">
          {notice}
        </div>
      )}

      <div className="min-h-0 flex-1">
        {loading ? (
          <p className="p-6 text-sm text-muted-foreground">正在读取会话…</p>
        ) : (
          <ConversationView
            snapshot={snapshot}
            workspace={snapshot?.workspace ?? null}
            projects={snapshot?.projects ?? []}
            disabled={disabled}
            runs={snapshot?.runs ?? []}
            inspectorTab={inspectorTab}
            onInspectorTabChange={setInspectorTab}
            settingsTab={settingsTab}
            onSettingsTabChange={setSettingsTab}
            onOpenRun={() => setInspectorTab("runs")}
            onSwitchProject={(path) => {
              void perform("正在切换项目", () => api.setWorkspace(path));
            }}
            onRefreshSnapshot={() => {
              void perform("正在重新探测执行环境", () => api.snapshot());
            }}
            onSelectEngine={(kind) => {
              void perform("正在切换容器引擎", () => api.selectEngine(kind));
            }}
            onPrepareEnvironment={() => {
              void perform("正在准备执行环境", () => api.prepareEnvironment());
            }}
            onRunTask={(task) => {
              setInspectorTab("runs");
              void perform(`正在重跑 ${task.name}`, () => api.runTask(task.id));
            }}
          />
        )}
      </div>
    </div>
  );
}

function isRunRecord(value: AppSnapshot | RunRecord): value is RunRecord {
  return "runDirectory" in value;
}
