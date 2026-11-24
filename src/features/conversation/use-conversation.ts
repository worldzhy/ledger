import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import type {
  AgentEvent,
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ConnectionProfile,
  ContextRecord,
  ConversationSession,
  ConversationSummary,
  ProjectPolicy,
  RepeatableTask,
  ToolCallRecord,
  WorkspaceDataFile,
} from "@/lib/generated";
import { api } from "@/lib/api";

const AGENT_EVENT = "agent://event";

export function useConversation({ workspace, disabled }: { workspace: string | null; disabled: boolean }) {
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
  const [dataFiles, setDataFiles] = useState<WorkspaceDataFile[] | null>(null);
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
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

  const loadContextData = useCallback(async () => {
    if (!workspace) {
      setDataFiles([]);
      setConnections([]);
      setPolicy(null);
      setTasks([]);
      return;
    }
    try {
      const [files, nextConnections, nextPolicy, nextTasks] = await Promise.all([
        api.workspaceDataFiles(),
        api.connections(),
        api.projectPolicy(),
        api.listTasks(),
      ]);
      setDataFiles(files);
      setConnections(nextConnections);
      setPolicy(nextPolicy);
      setTasks(nextTasks);
    } catch (caught) {
      setError(String(caught));
    }
  }, [workspace]);

  useEffect(() => {
    void loadContextData();
  }, [loadContextData]);

  const insertReference = useCallback((text: string) => {
    setDraft((current) => (current.trim().length > 0 ? `${current.replace(/\s+$/, "")}\n${text}` : text));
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
            setStreaming((current) => ({
              ...current,
              [payload.messageId!]: "",
            }));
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
                ? {
                    ...current,
                    messages: mergeMessage(current.messages, message),
                  }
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
            setApprovals((current) => [...current.filter((item) => item.id !== request.id), request]);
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
      const updated = await api.runModelInfer(session.id, inferPath.trim(), inferInstruction.trim());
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

  const importFile = useCallback(async () => {
    if (!workspace) {
      return;
    }
    const selected = await open({
      multiple: false,
      directory: false,
      title: "选择要引用的数据文件",
    });
    if (typeof selected !== "string") {
      return;
    }
    setBusy("正在导入文件");
    setError(null);
    try {
      const relative = await api.importWorkspaceFile(selected);
      insertReference(`[引用] ${relative}`);
      await loadContextData();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [workspace, insertReference, loadContextData]);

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

  return {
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
    locked: disabled || busy !== null,
    openSession,
    send,
    decide,
    infer,
    importFile,
    insertReference,
    createSession,
  };
}

export type ConversationState = ReturnType<typeof useConversation>;

function mergeMessage(messages: ChatMessage[], incoming: ChatMessage): ChatMessage[] {
  const index = messages.findIndex((message) => message.id === incoming.id);
  if (index === -1) {
    return [...messages, incoming];
  }
  const next = messages.slice();
  next[index] = incoming;
  return next;
}
