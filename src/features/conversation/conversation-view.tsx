import { Loader2, Settings2, Sparkles } from "lucide-react";

import { SettingsView } from "@/components/settings-view";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";

import { Composer } from "./composer";
import { ContextPanel } from "./context-panel";
import { InferDialog } from "./infer-dialog";
import { MessageList } from "./message-list";
import { SessionList } from "./session-list";
import { useConversation } from "./use-conversation";

export function ConversationView({
  workspace,
  disabled,
}: {
  workspace: string | null;
  disabled: boolean;
}) {
  const {
    tab,
    setTab,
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
    bottom,
    locked,
    openSession,
    send,
    decide,
    infer,
    createSession,
  } = useConversation({ workspace, disabled });

  return (
    <div className="space-y-4">
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Button
            size="sm"
            variant={tab === "chat" ? "secondary" : "ghost"}
            onClick={() => setTab("chat")}
          >
            会话
          </Button>
          <Button
            size="sm"
            variant={tab === "settings" ? "secondary" : "ghost"}
            onClick={() => setTab("settings")}
            disabled={!workspace}
          >
            <Settings2 />
            会话设置
          </Button>
        </div>
        {busy && (
          <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" />
            {busy}
          </span>
        )}
      </div>

      {!workspace ? (
        <Card>
          <CardContent className="py-6 text-sm text-muted-foreground">
            先在“执行”页选择工作区。会话记录写入工作区的 .ledger/sessions。
          </CardContent>
        </Card>
      ) : tab === "settings" ? (
        <SettingsView disabled={disabled} />
      ) : (
        <div className="grid gap-4 lg:grid-cols-[220px_1fr]">
          <SessionList
            sessions={sessions}
            activeId={active?.id ?? null}
            loading={loading}
            locked={locked}
            onCreate={() => void createSession()}
            onOpen={(sessionId) => void openSession(sessionId)}
          />

          <Card>
            <CardHeader className="gap-2">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="space-y-1">
                  <CardTitle>{active?.title ?? "新会话"}</CardTitle>
                  <CardDescription>
                    上下文只上送工作区元数据与 CSV
                    结构；模型请求与会话都会经过审批卡片。
                  </CardDescription>
                </div>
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
              {contextOpen && (
                <ContextPanel
                  contexts={contexts}
                  onClose={() => setContextOpen(false)}
                />
              )}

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
              />
            </CardContent>
          </Card>
        </div>
      )}
    </div>
  );
}
