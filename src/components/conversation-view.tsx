import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Loader2,
  MessageSquarePlus,
  Send,
  Settings2,
  ShieldCheck,
  Sparkles,
  Wrench,
} from "lucide-react";

import { SettingsView } from "@/components/settings-view";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import type {
  AgentEvent,
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ContextRecord,
  ConversationSession,
  ConversationSummary,
  ToolCallRecord,
} from "@/lib/generated";
import { api } from "@/lib/api";
import {
  actionLabel,
  categoryLabel,
  formatBytes,
  formatTime,
  roleLabel,
  toolLabel,
  toolStatusLabel,
} from "@/lib/labels";

const AGENT_EVENT = "agent://event";

export function ConversationView({
  workspace,
  disabled,
}: {
  workspace: string | null;
  disabled: boolean;
}) {
  const [tab, setTab] = useState<"chat" | "settings">("chat");
  const [sessions, setSessions] = useState<ConversationSummary[]>([]);
  const [active, setActive] = useState<ConversationSession | null>(null);
  const [streaming, setStreaming] = useState<Record<string, string>>({});
  const [approvals, setApprovals] = useState<ApprovalRequest[]>([]);
  const [records, setRecords] = useState<Record<string, ToolCallRecord>>({});
  const [draft, setDraft] = useState("");
  const [inferOpen, setInferOpen] = useState(false);
  const [inferPath, setInferPath] = useState("");
  const [inferInstruction, setInferInstruction] = useState("");
  const [contextOpen, setContextOpen] = useState(false);
  const [contexts, setContexts] = useState<ContextRecord[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const activeId = useRef<string | null>(null);
  const bottom = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    activeId.current = active?.id ?? null;
  }, [active]);

  const refreshSessions = useCallback(async () => {
    try {
      setSessions(await api.listSessions());
    } catch (caught) {
      setError(String(caught));
    }
  }, []);

  const openSession = useCallback(async (sessionId: string) => {
    setBusy("正在读取会话");
    setError(null);
    try {
      const session = await api.loadSession(sessionId);
      const pending = await api.pendingApprovals(sessionId);
      setActive(session);
      setStreaming({});
      setApprovals(pending);
      setRecords({});
      setContexts(null);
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
        const list = await api.listSessions();
        if (cancelled) {
          return;
        }
        setSessions(list);
        if (list.length > 0) {
          const session = await api.loadSession(list[0].id);
          const pending = await api.pendingApprovals(list[0].id);
          if (!cancelled) {
            setActive(session);
            setApprovals(pending);
          }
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

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<AgentEvent>(AGENT_EVENT, (event) => {
      const payload = event.payload;
      if (payload.sessionId !== activeId.current) {
        return;
      }
      switch (payload.kind) {
        case "turnStarted":
          if (payload.messageId) {
            setStreaming((current) => ({ ...current, [payload.messageId!]: "" }));
          }
          break;
        case "delta":
          if (payload.messageId) {
            setStreaming((current) => ({
              ...current,
              [payload.messageId!]: (current[payload.messageId!] ?? "") + (payload.text ?? ""),
            }));
          }
          break;
        case "message":
          if (payload.message) {
            const message = payload.message;
            setActive((current) =>
              current
                ? { ...current, messages: mergeMessage(current.messages, message) }
                : current,
            );
            setStreaming((current) => {
              const next = { ...current };
              delete next[message.id];
              return next;
            });
          }
          break;
        case "approval":
          if (payload.approval) {
            const request = payload.approval;
            setApprovals((current) => [
              ...current.filter((item) => item.id !== request.id),
              request,
            ]);
          }
          break;
        case "toolFinished":
          if (payload.record) {
            const record = payload.record;
            setRecords((current) => ({ ...current, [record.id]: record }));
          }
          break;
        case "turnFinished":
          setBusy(null);
          break;
        case "failed":
          setError(payload.error ?? "本轮执行失败");
          setBusy(null);
          break;
      }
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [active?.messages.length, streaming]);

  const loadContexts = useCallback(async () => {
    if (!active) {
      return;
    }
    try {
      setContexts(await api.contextRecords(active.id));
    } catch (caught) {
      setError(String(caught));
    }
  }, [active]);

  useEffect(() => {
    if (contextOpen && !busy) {
      void loadContexts();
    }
  }, [busy, contextOpen, loadContexts]);

  const ensureSession = useCallback(async () => {
    if (active) {
      return active;
    }
    const created = await api.createSession();
    activeId.current = created.id;
    setActive(created);
    await refreshSessions();
    return created;
  }, [active, refreshSessions]);

  const send = useCallback(async () => {
    const text = draft.trim();
    if (!text || busy || approvals.length > 0 || !workspace) {
      return;
    }
    setBusy("等待模型响应");
    setError(null);
    setDraft("");
    try {
      const session = await ensureSession();
      const updated = await api.sendMessage(session.id, text);
      setActive(updated);
      setStreaming({});
      setApprovals([]);
      await refreshSessions();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [approvals.length, busy, draft, ensureSession, refreshSessions, workspace]);

  const decide = useCallback(
    async (id: string, action: ApprovalAction) => {
      if (!active) {
        return;
      }
      setError(null);
      try {
        await api.resolveApproval(active.id, id, action);
        setApprovals((current) => current.filter((item) => item.id !== id));
      } catch (caught) {
        setError(String(caught));
      }
    },
    [active],
  );

  const infer = useCallback(async () => {
    if (!inferPath.trim() || !inferInstruction.trim() || busy || !workspace) {
      return;
    }
    setBusy("等待审批");
    setError(null);
    try {
      const session = await ensureSession();
      const updated = await api.runModelInfer(
        session.id,
        inferPath.trim(),
        inferInstruction.trim(),
      );
      setActive(updated);
      setInferOpen(false);
      setInferPath("");
      setInferInstruction("");
      setApprovals([]);
      await refreshSessions();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [busy, ensureSession, inferInstruction, inferPath, refreshSessions, workspace]);

  const createSession = useCallback(async () => {
    setBusy("正在新建会话");
    setError(null);
    try {
      const created = await api.createSession();
      activeId.current = created.id;
      setActive(created);
      setStreaming({});
      setApprovals([]);
      setRecords({});
      await refreshSessions();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [refreshSessions]);

  const locked = disabled || busy !== null;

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
          <Card className="h-fit">
            <CardHeader className="space-y-2">
              <CardTitle className="text-sm">会话</CardTitle>
              <Button
                size="sm"
                variant="outline"
                disabled={locked}
                onClick={() => void createSession()}
              >
                <MessageSquarePlus />
                新建会话
              </Button>
            </CardHeader>
            <CardContent className="space-y-1">
              {loading && (
                <p className="text-xs text-muted-foreground">正在读取…</p>
              )}
              {!loading && sessions.length === 0 && (
                <p className="text-xs text-muted-foreground">还没有会话。</p>
              )}
              {sessions.map((session) => (
                <button
                  key={session.id}
                  type="button"
                  className={
                    session.id === active?.id
                      ? "w-full rounded-md bg-accent px-2 py-2 text-left text-xs text-accent-foreground"
                      : "w-full rounded-md px-2 py-2 text-left text-xs hover:bg-accent"
                  }
                  disabled={locked}
                  onClick={() => void openSession(session.id)}
                >
                  <span className="block truncate font-medium">{session.title}</span>
                  <span className="block text-muted-foreground">
                    {formatTime(session.updatedAt)} · {session.messageCount} 条
                  </span>
                </button>
              ))}
            </CardContent>
          </Card>

          <Card>
            <CardHeader className="gap-2">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="space-y-1">
                  <CardTitle>{active?.title ?? "新会话"}</CardTitle>
                  <CardDescription>
                    上下文只上送工作区元数据与 CSV 结构；模型请求与会话都会经过审批卡片。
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
                <div className="space-y-2 rounded-md border bg-muted/20 p-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-xs text-muted-foreground">
                      模型实际收到的内容清单；只含元数据与哈希，数据行不会进入上下文。
                    </p>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setContextOpen(false)}
                    >
                      收起
                    </Button>
                  </div>
                  {contexts === null && (
                    <p className="text-xs text-muted-foreground">正在读取…</p>
                  )}
                  {contexts?.length === 0 && (
                    <p className="text-xs text-muted-foreground">还没有模型调用。</p>
                  )}
                  {contexts?.map((record) => (
                    <div
                      key={`${record.recordedAt}-${record.hash}`}
                      className="space-y-1 rounded-md border bg-card px-3 py-2 text-xs"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <Badge variant="outline">{record.layers}</Badge>
                        <span className="font-medium">{record.endpoint}</span>
                        <span className="font-mono text-muted-foreground">
                          {record.model}
                        </span>
                        <span className="text-muted-foreground">
                          {formatTime(record.recordedAt)}
                        </span>
                      </div>
                      <div className="text-muted-foreground">
                        {record.files} 个文件 · {formatBytes(record.bytes)} · 规则{" "}
                        {record.rulesVersion} · 哈希{" "}
                        <span className="font-mono">
                          {record.hash.slice(0, 12)}
                        </span>
                      </div>
                    </div>
                  ))}
                </div>
              )}

              {inferOpen && (
                <div className="space-y-2 rounded-md border border-dashed p-3">
                  <p className="text-xs text-muted-foreground">
                    只分析你显式指定的工作区文件；每次调用都会单独审批，且不会在会话循环内自动触发。
                  </p>
                  <Input
                    value={inferPath}
                    placeholder="工作区内的文件路径，例如 data/sales.csv"
                    disabled={locked}
                    spellCheck={false}
                    onChange={(event) => setInferPath(event.target.value)}
                  />
                  <Textarea
                    value={inferInstruction}
                    placeholder="分析要求，例如：按月份汇总销售额并给出趋势判断"
                    disabled={locked}
                    onChange={(event) => setInferInstruction(event.target.value)}
                  />
                  <Button
                    size="sm"
                    disabled={
                      locked || !inferPath.trim() || !inferInstruction.trim()
                    }
                    onClick={() => void infer()}
                  >
                    发起分析
                  </Button>
                </div>
              )}

              <div className="max-h-[calc(100vh-380px)] min-h-[320px] space-y-3 overflow-y-auto rounded-md border bg-muted/20 p-3">
                {!active && (
                  <p className="text-sm text-muted-foreground">
                    新建会话后，用自然语言描述你想完成的数据工作。
                  </p>
                )}
                {active?.messages.map((message) => (
                  <MessageBubble
                    key={message.id}
                    message={message}
                    record={
                      message.toolCallId ? records[message.toolCallId] : undefined
                    }
                  />
                ))}
                {Object.entries(streaming).map(([messageId, text]) => (
                  <div key={messageId} className="space-y-1">
                    <div className="flex items-center gap-2 text-xs text-muted-foreground">
                      <span>模型</span>
                      <Loader2 className="size-3 animate-spin" />
                    </div>
                    <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">
                      {text || "…"}
                    </div>
                  </div>
                ))}
                {approvals.map((request) => (
                  <ApprovalCard
                    key={request.id}
                    request={request}
                    disabled={disabled}
                    onDecide={(action) => void decide(request.id, action)}
                  />
                ))}
                <div ref={bottom} />
              </div>

              <div className="space-y-2">
                <Textarea
                  value={draft}
                  placeholder="例如：用 db.query 统计 sales 表的月度汇总，结果写入工作区"
                  disabled={locked}
                  onChange={(event) => setDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                      event.preventDefault();
                      void send();
                    }
                  }}
                />
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
                  <span>
                    ⌘/Ctrl + Enter 发送 · 工具结果只回传路径与结构
                  </span>
                  <Button
                    size="sm"
                    disabled={
                      locked ||
                      approvals.length > 0 ||
                      draft.trim().length === 0
                    }
                    onClick={() => void send()}
                  >
                    <Send />
                    发送
                  </Button>
                </div>
                {approvals.length > 0 && (
                  <p className="text-xs text-muted-foreground">
                    有待处理的审批请求；处理后会继续本轮执行。
                  </p>
                )}
              </div>
            </CardContent>
          </Card>
        </div>
      )}
    </div>
  );
}

function MessageBubble({
  message,
  record,
}: {
  message: ChatMessage;
  record?: ToolCallRecord;
}) {
  if (message.role === "user") {
    return (
      <div className="flex justify-end">
        <div className="max-w-[85%] whitespace-pre-wrap rounded-md bg-primary px-3 py-2 text-sm text-primary-foreground">
          {message.content}
        </div>
      </div>
    );
  }

  if (message.role === "tool") {
    const result = message.toolResult;
    return (
      <div className="rounded-md border bg-card px-3 py-2 text-sm">
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          <Wrench className="size-3.5" />
          <span>{toolLabel(message.toolName ?? "tool")}</span>
          {result && (
            <Badge
              variant={
                result.status === "succeeded"
                  ? "success"
                  : result.status === "denied"
                    ? "outline"
                    : "destructive"
              }
            >
              {toolStatusLabel(result.status)}
            </Badge>
          )}
          {record?.authorization && (
            <span>
              {record.authorization === "projectPolicy"
                ? "项目永久授权"
                : record.authorization === "runOnce"
                  ? "本次允许"
                  : "已拒绝"}
            </span>
          )}
        </div>
        {result && (
          <div className="mt-1 space-y-1 text-xs text-muted-foreground">
            <div className="flex flex-wrap gap-3">
              {result.rowCount !== null && <span>{result.rowCount} 行</span>}
              {result.statusCode !== null && <span>HTTP {result.statusCode}</span>}
              <span>
                入 {formatBytes(result.bytesIn)} · 出 {formatBytes(result.bytesOut)}
              </span>
              {result.truncated && <span>已截断</span>}
            </div>
            {result.columns.length > 0 && (
              <div className="break-words">
                列：
                {result.columns
                  .map((column) => `${column.name} (${column.kind})`)
                  .join("、")}
              </div>
            )}
            {result.artifactPath && (
              <div className="break-all font-mono">{result.artifactPath}</div>
            )}
            {result.errorMessage && (
              <div className="text-destructive">{result.errorMessage}</div>
            )}
          </div>
        )}
      </div>
    );
  }

  if (message.role === "system") {
    return (
      <div className="rounded-md border border-dashed px-3 py-2 text-xs text-muted-foreground">
        {message.content}
      </div>
    );
  }

  return (
    <div className="space-y-1">
      <div className="text-xs text-muted-foreground">{roleLabel(message.role)}</div>
      <div className="whitespace-pre-wrap rounded-md border bg-card px-3 py-2 text-sm">
        {message.content || "（无文本输出）"}
      </div>
      {message.toolCalls.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {message.toolCalls.map((call) => (
            <Badge key={call.id} variant="outline">
              {toolLabel(call.tool)}
            </Badge>
          ))}
        </div>
      )}
    </div>
  );
}

function ApprovalCard({
  request,
  disabled,
  onDecide,
}: {
  request: ApprovalRequest;
  disabled: boolean;
  onDecide: (action: ApprovalAction) => void;
}) {
  return (
    <div className="rounded-md border border-amber-500/50 bg-amber-500/5 p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <ShieldCheck className="size-4 text-amber-600" />
        <span className="font-medium">{toolLabel(request.tool)}需要确认</span>
        <Badge variant="outline">{categoryLabel(request.category)}</Badge>
        <Badge variant="outline">{request.reversible ? "可撤销" : "不可撤销"}</Badge>
      </div>
      <p className="mt-2">{request.summary}</p>
      <ul className="mt-2 space-y-1 text-xs text-muted-foreground">
        <li>
          <span className="text-foreground">目标：</span>
          <span className="font-mono">{request.target}</span>
        </li>
        <li>
          <span className="text-foreground">影响范围：</span>
          {request.impact}
        </li>
        {request.fields.map((field) => (
          <li key={field} className="break-all">
            {field}
          </li>
        ))}
      </ul>
      <div className="mt-3 flex flex-wrap gap-2">
        <Button size="sm" disabled={disabled} onClick={() => onDecide("allowOnce")}>
          {actionLabel("allowOnce")}
        </Button>
        {request.permanentAllowed && (
          <Button
            size="sm"
            variant="outline"
            disabled={disabled}
            onClick={() => onDecide("allowProject")}
          >
            {actionLabel("allowProject")}
          </Button>
        )}
        <Button
          size="sm"
          variant="ghost"
          disabled={disabled}
          onClick={() => onDecide("deny")}
        >
          {actionLabel("deny")}
        </Button>
      </div>
      {!request.permanentAllowed && (
        <p className="mt-2 text-xs text-muted-foreground">
          该动作必须每次确认，不提供永久允许。
        </p>
      )}
    </div>
  );
}

function mergeMessage(
  messages: ChatMessage[],
  incoming: ChatMessage,
): ChatMessage[] {
  const index = messages.findIndex((message) => message.id === incoming.id);
  if (index === -1) {
    return [...messages, incoming];
  }
  const next = messages.slice();
  next[index] = incoming;
  return next;
}
