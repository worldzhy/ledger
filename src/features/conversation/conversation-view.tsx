import { Loader2, Plus, Sparkles } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";
import { ViewShell } from "@/features/shell/view-shell";
import type { RunRecord } from "@/lib/generated";

import { Composer } from "./composer";
import { ContextPanel } from "./context-panel";
import { ConversationSidePanel } from "./context-side-panel";
import { InferDialog } from "./infer-dialog";
import { MessageList } from "./message-list";
import { useConversation } from "./use-conversation";

export function ConversationView({
  workspace,
  disabled,
  runs,
  onOpenRun,
}: {
  workspace: string | null;
  disabled: boolean;
  runs: RunRecord[];
  onOpenRun: (runId: string) => void;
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
    connections,
    policy,
    tasks,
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

  return (
    <ViewShell
      side={
        workspace ? (
          <ConversationSidePanel
            dataFiles={dataFiles}
            connections={connections}
            policy={policy}
            tasks={tasks}
            runs={runs}
            busy={locked}
            onImport={() => void importFile()}
            onInsert={insertReference}
            onOpenRun={onOpenRun}
          />
        ) : undefined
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

          {!workspace ? (
            <Card>
              <CardContent className="py-6 text-sm text-muted-foreground">
                先在“执行”页选择工作区。会话记录写入工作区的 .ledger/sessions。
              </CardContent>
            </Card>
          ) : (
            <>
              <div className="flex items-center gap-2">
                <select
                  className="h-8 min-w-0 flex-1 rounded-md border border-input bg-background px-2 text-sm"
                  value={active?.id ?? ""}
                  disabled={loading || locked || sessions.length === 0}
                  onChange={(event) => {
                    if (event.target.value) {
                      void openSession(event.target.value);
                    }
                  }}
                >
                  {sessions.length === 0 ? (
                    <option value="">暂无会话</option>
                  ) : (
                    sessions.map((session) => (
                      <option key={session.id} value={session.id}>
                        {session.title}
                      </option>
                    ))
                  )}
                </select>
                <Button size="sm" variant="outline" disabled={locked} onClick={() => void createSession()}>
                  <Plus />
                  新建
                </Button>
                <span className="shrink-0 text-[11px] text-muted-foreground">{sessions.length} 个会话</span>
              </div>

              <Card>
                <CardHeader className="gap-2">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <CardDescription className="max-w-xl">
                      上下文只上送工作区元数据与白名单样本；模型请求与会话都会经过审批卡片。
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
                        disabled={locked}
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
            </>
          )}
        </div>
      }
      inspector={
        workspace && contextOpen ? (
          <ContextPanel contexts={contexts} onClose={() => setContextOpen(false)} />
        ) : undefined
      }
    />
  );
}
