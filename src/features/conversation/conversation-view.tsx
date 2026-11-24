import { Loader2, Plus, Sparkles } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";
import { ViewShell } from "@/features/shell/view-shell";
import type { SessionRef } from "@/lib/api";
import type { RunRecord } from "@/lib/generated";
import { projectName } from "@/lib/labels";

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
  onSwitchProject: (path: string) => void;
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
  const projectSessions = sessions.filter((session) => session.scope === "project");
  const temporarySessions = sessions.filter((session) => session.scope === "temporary");

  return (
    <ViewShell
      side={
        target ? (
          <ConversationSidePanel
            dataFiles={dataFiles}
            policy={policy}
            tasks={tasks}
            runs={active?.scope === "temporary" ? [] : runs}
            target={target}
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

          <div className="flex items-center gap-2">
            <select
              className="h-8 min-w-0 flex-1 rounded-md border border-input bg-background px-2 text-sm"
              value={workspace ?? ""}
              disabled={loading || locked || projects.length === 0}
              aria-label="切换项目"
              onChange={(event) => {
                const next = event.target.value;
                if (next && next !== workspace) {
                  onSwitchProject(next);
                }
              }}
            >
              {!workspace && <option value="">未打开项目</option>}
              {projects.map((path) => (
                <option key={path} value={path}>
                  {projectName(path)}
                </option>
              ))}
            </select>
            <span className="shrink-0 text-[11px] text-muted-foreground">{workspace ? "项目会话" : "临时工作区"}</span>
          </div>

          <div className="flex items-center gap-2">
            <select
              className="h-8 min-w-0 flex-1 rounded-md border border-input bg-background px-2 text-sm"
              value={active?.id ?? ""}
              disabled={loading || locked || sessions.length === 0}
              onChange={(event) => {
                const selected = sessions.find((session) => session.id === event.target.value);
                if (selected) {
                  void openSession(selected.id, selected.scope);
                }
              }}
            >
              {sessions.length === 0 ? (
                <option value="">暂无会话</option>
              ) : (
                <>
                  {projectSessions.length > 0 && (
                    <optgroup label="项目会话">
                      {projectSessions.map((session) => (
                        <option key={session.id} value={session.id}>
                          {session.title}
                        </option>
                      ))}
                    </optgroup>
                  )}
                  {temporarySessions.length > 0 && (
                    <optgroup label="临时会话">
                      {temporarySessions.map((session) => (
                        <option key={session.id} value={session.id}>
                          {session.title}
                        </option>
                      ))}
                    </optgroup>
                  )}
                </>
              )}
            </select>
            <Button
              size="sm"
              variant="outline"
              disabled={locked || !workspace}
              title="在当前项目新建会话"
              onClick={() => void createSession("project")}
            >
              <Plus />
              新建
            </Button>
            <Button
              size="sm"
              variant="outline"
              disabled={locked}
              title="新建不属于任何项目的临时会话"
              onClick={() => void createSession("temporary")}
            >
              临时
            </Button>
            {active?.scope === "temporary" && <Badge variant="outline">临时会话</Badge>}
          </div>

          <Card>
            <CardHeader className="gap-2">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <CardDescription className="max-w-xl">
                  {workspace
                    ? "项目会话与临时会话并存；上下文只上送工作区元数据与白名单样本，模型请求与会话都会经过审批卡片。"
                    : "未选择项目时，会话运行在独立的临时工作区，不影响任何项目；模型端点在“设置”页配置，数据连接在左栏“数据源”中管理。"}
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
      inspector={contextOpen ? <ContextPanel contexts={contexts} onClose={() => setContextOpen(false)} /> : undefined}
    />
  );
}
