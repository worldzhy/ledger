import { useCallback, useEffect, useState } from "react";

import { ErrorNotice } from "@/components/ui/error-notice";
import { ConversationView } from "@/features/conversation/conversation-view";
import type { SettingsTab } from "@/features/settings/settings-panel";
import type { AppSnapshot, RunRecord } from "@/lib/generated";
import { api, commandError, type CommandError } from "@/lib/api";

export default function App() {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [settingsTab, setSettingsTab] = useState<SettingsTab | null>(null);
  const [inspectorTab, setInspectorTab] = useState<string | null>("approvals");

  const perform = useCallback(
    async (
      label: string,
      action: () => Promise<AppSnapshot | RunRecord>,
      options?: { banner?: boolean },
    ): Promise<string | null> => {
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
        return null;
      } catch (caught) {
        const failure = commandError(caught);
        // Errors owned by a panel are rendered there; repeating them in the
        // window banner would show the same failure twice.
        if (options?.banner !== false) {
          setError(failure);
        }
        return failure.message;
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
        if (!cancelled) setSnapshot(next);
      } catch (caught) {
        if (!cancelled) setError(commandError(caught));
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
        <div className="pointer-events-none absolute left-0 right-0 top-0 z-40">
          <ErrorNotice
            variant="banner"
            code={error.code}
            message={error.message}
            retryable={error.retryable}
            onDismiss={() => setError(null)}
          />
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
            onPrepareEnvironment={() =>
              perform("正在构建基础镜像并自检", () => api.prepareEnvironment(), { banner: false })
            }
            onRunTask={(task) => {
              setInspectorTab("runs");
              void perform(`正在重跑 ${task.name}`, async () => {
                const outcome = await api.runTask(task.id);
                if (outcome.analysis?.message) {
                  setError({
                    code: outcome.analysis.record.errorCode ?? "analysis_failed",
                    message: outcome.analysis.message,
                    retryable: false,
                  });
                }
                return outcome.run;
              });
            }}
            onRetryAnalysis={async (analysisId) => {
              await perform("正在重试分析流程", async () => {
                const outcome = await api.retryAnalysis(analysisId);
                if (outcome.analysis?.message) {
                  setError({
                    code: outcome.analysis.record.errorCode ?? "analysis_failed",
                    message: outcome.analysis.message,
                    retryable: false,
                  });
                }
                return outcome.run;
              });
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
