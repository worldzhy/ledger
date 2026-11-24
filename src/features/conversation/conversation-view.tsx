import { useEffect, useState } from "react";
import { Loader2, Sparkles } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { ViewShell } from "@/features/shell/view-shell";
import { api, type SessionRef } from "@/lib/api";
import type { ArtifactPreview, RunRecord } from "@/lib/generated";

import { Composer } from "./composer";
import { ContextPanel } from "./context-panel";
import { ConversationSidePanel } from "./context-side-panel";
import { InferDialog } from "./infer-dialog";
import { MessageList } from "./message-list";
import { useConversation } from "./use-conversation";

export function ConversationView({
  workspace,
  projects,
  disabled,
  runs,
  onOpenRun,
  onSwitchProject,
}: {
  workspace: string | null;
  projects: string[];
  disabled: boolean;
  runs: RunRecord[];
  onOpenRun: (runId: string) => void;
  onSwitchProject: (path: string | null) => void;
}) {
  const {
    sessions,
    active,
    streaming,
    approvals,
    records,
    draft,
    setDraft,
    inferOpen,
    setInferOpen,
    inferPath,
    setInferPath,
    inferInstruction,
    setInferInstruction,
    contextOpen,
    setContextOpen,
    contexts,
    busy,
    error,
    loading,
    dataFiles,
    policy,
    tasks,
    diffs,
    previewDiff,
    diffPreview,
    clearDiffPreview,
    diffError,
    clearDiffError,
    bottom,
    locked,
    openSession,
    send,
    decide,
    infer,
    importFile,
    insertReference,
    createSession,
  } = useConversation({ workspace, disabled });

  const target: SessionRef | null = active
    ? { scope: active.scope, sessionId: active.id }
    : workspace
      ? { scope: "project" }
      : null;
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);

  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
  }, [active?.id]);

  async function togglePreview(path: string) {
    if (preview?.path === path) {
      setPreview(null);
      setPreviewError(null);
      return;
    }
    if (!target) {
      return;
    }
    setPreviewError(null);
    try {
      setPreview(await api.readArtifact(path, target));
    } catch (error) {
      setPreview(null);
      setPreviewError(String(error));
    }
  }

  return (
    <ViewShell
      side={
        <ConversationSidePanel
          dataFiles={dataFiles}
          diffs={diffs}
          policy={policy}
          tasks={tasks}
          runs={active?.scope === "temporary" ? [] : runs}
          target={target}
          workspace={workspace}
          projects={projects}
          sessions={sessions}
          activeSessionId={active?.id ?? null}
          loading={loading}
          busy={locked}
          onImport={() => void importFile()}
          onInsert={insertReference}
          onPreview={(path) => void togglePreview(path)}
          onPreviewDiff={(diffId) => void previewDiff(diffId)}
          onOpenRun={onOpenRun}
          onSwitchProject={onSwitchProject}
          onOpenSession={(session) => void openSession(session.id, session.scope)}
          onCreateSession={(scope) => {
            void (async () => {
              await createSession(scope);
              if (scope === "temporary" && workspace) {
                onSwitchProject(null);
              }
            })();
          }}
        />
      }
      main={
        <div className="space-y-4">
          {error && (
            <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
              {error}
            </div>
          )}

          {busy && (
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <Loader2 className="size-3.5 animate-spin" />
              {busy}
            </div>
          )}

          <Card>
            <CardHeader className="gap-2">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <CardDescription className="max-w-xl">
                  {workspace
                    ? "只显示当前项目的会话；上下文只上送工作区元数据与白名单样本，模型请求与会话都会经过审批卡片。"
                    : "临时项目：会话运行在独立临时工作区，不影响任何项目；模型端点在“设置”页配置，数据连接在左栏“数据源”中管理。"}
                </CardDescription>
                <div className="flex flex-wrap gap-2">
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={!active}
                    onClick={() => setContextOpen((current) => !current)}
                  >
                    发送清单
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={!active || locked}
                    onClick={() => setInferOpen((current) => !current)}
                  >
                    <Sparkles />
                    显式模型分析
                  </Button>
                </div>
              </div>
            </CardHeader>
            <CardContent className="space-y-3">
              {inferOpen && (
                <InferDialog
                  path={inferPath}
                  instruction={inferInstruction}
                  locked={locked}
                  onPathChange={setInferPath}
                  onInstructionChange={setInferInstruction}
                  onSubmit={() => void infer()}
                />
              )}

              <MessageList
                active={active}
                streaming={streaming}
                approvals={approvals}
                records={records}
                bottom={bottom}
                disabled={disabled}
                onDecide={(id, action) => void decide(id, action)}
              />

              <Composer
                draft={draft}
                locked={locked}
                hasApprovals={approvals.length > 0}
                onChange={setDraft}
                onSend={() => void send()}
                onImportFile={() => void importFile()}
              />
            </CardContent>
          </Card>
        </div>
      }
      inspector={
        contextOpen ? (
          <ContextPanel contexts={contexts} onClose={() => setContextOpen(false)} />
        ) : preview ? (
          <ArtifactPreviewPanel preview={preview} onClose={() => setPreview(null)} />
        ) : diffPreview ? (
          <ArtifactPreviewPanel preview={diffPreview} onClose={clearDiffPreview} />
        ) : diffError ? (
          <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
            <p className="break-all">{diffError}</p>
            <Button size="sm" variant="ghost" onClick={clearDiffError}>
              关闭
            </Button>
          </div>
        ) : previewError ? (
          <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
            <p className="break-all">{previewError}</p>
            <Button size="sm" variant="ghost" onClick={() => setPreviewError(null)}>
              关闭
            </Button>
          </div>
        ) : undefined
      }
    />
  );
}
