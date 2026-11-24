import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import type {
  AgentEvent,
  ApprovalAction,
  ApprovalRequest,
  ArtifactPreview,
  ChatMessage,
  ContextRecord,
  ConversationSession,
  ConversationSummary,
  DiffRecord,
  ProjectPolicy,
  RepeatableTask,
  SessionScope,
  ToolCallRecord,
  WorkspaceDataFile,
} from "@/lib/generated";
import { api, type SessionRef } from "@/lib/api";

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
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [diffPreview, setDiffPreview] = useState<ArtifactPreview | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);
  const activeId = useRef<string | null>(null);
  const refreshContext = useRef<() => void>(() => {});
  const targetRef = useRef<SessionRef | null>(null);
  const bottom = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    activeId.current = active?.id ?? null;
  }, [active]);

  const loadSessionList = useCallback(async () => {
    return api.listSessions(workspace ? "project" : "temporary");
  }, [workspace]);

  const refreshSessions = useCallback(async () => {
    try {
      setSessions(await loadSessionList());
    } catch (caught) {
      setError(String(caught));
    }
  }, [loadSessionList]);

  const activeScope = active?.scope;
  const activeSessionId = active?.id;

  /** Workspace used by the context panel: the active session, else the project. */
  const contextRef: SessionRef | null =
    activeSessionId && activeScope
      ? { scope: activeScope, sessionId: activeSessionId }
      : workspace
        ? { scope: "project" }
        : null;

  useEffect(() => {
    targetRef.current = contextRef;
    setDiffPreview(null);
    setDiffError(null);
  }, [contextRef?.scope, contextRef?.sessionId, workspace]);

  const loadContextData = useCallback(async () => {
    if (!contextRef) {
      setDataFiles([]);
      setPolicy(null);
      setTasks([]);
      setDiffs([]);
      return;
    }
    try {
      const [files, nextPolicy, nextTasks, nextDiffs] = await Promise.all([
        api.workspaceDataFiles(contextRef),
        api.projectPolicy(contextRef),
        api.listTasks(contextRef),
        api.dataDiffs(contextRef),
      ]);
      setDataFiles(files);
      setPolicy(nextPolicy);
      setTasks(nextTasks);
      setDiffs(nextDiffs);
    } catch (caught) {
      setError(String(caught));
    }
  }, [activeScope, activeSessionId, workspace]);

  const previewDiff = useCallback(
    async (diffId: string) => {
      if (!contextRef) {
        return;
      }
      setBusy("正在读取对比结果");
      setError(null);
      try {
        setDiffPreview(await api.dataPreviewDiff(diffId, contextRef));
        setDiffError(null);
      } catch (caught) {
        setDiffPreview(null);
        setDiffError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [contextRef],
  );

  useEffect(() => {
    void loadContextData();
  }, [loadContextData]);

  useEffect(() => {
    refreshContext.current = () => {
      void loadContextData();
    };
  }, [loadContextData]);

  const insertReference = useCallback((text: string) => {
    setDraft((current) => (current.trim().length > 0 ? `${current.replace(/\s+$/, "")}\n${text}` : text));
  }, []);

  const openSession = useCallback(async (sessionId: string, scope: SessionScope) => {
    setBusy("正在读取会话");
    setError(null);
    try {
      const session = await api.loadSession(sessionId, scope);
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
      setLoading(true);
      try {
        const list = await loadSessionList();
        if (cancelled) {
          return;
        }
        setSessions(list);
        const summary = list.find((item) => item.id === activeId.current) ?? list[0];
        if (!summary) {
          setActive(null);
          setStreaming({});
          setApprovals([]);
          return;
        }
        const session = await api.loadSession(summary.id, summary.scope);
        const pending = await api.pendingApprovals(summary.id);
        if (!cancelled) {
          setActive(session);
          activeId.current = session.id;
          setApprovals(pending);
          setStreaming({});
          setRecords({});
          setContexts(null);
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
  }, [loadSessionList]);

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
            if (record.tool === "data.diff") {
              const target = targetRef.current;
              if (record.status === "succeeded" && record.artifactPath && target) {
                void api
                  .readArtifact(record.artifactPath, target)
                  .then((preview) => {
                    setDiffPreview(preview);
                    setDiffError(null);
                  })
                  .catch((caught) => setDiffError(String(caught)));
              } else if (record.status !== "succeeded") {
                setDiffPreview(null);
                setDiffError(record.errorMessage ?? "对比失败");
              }
            }
          }
          refreshContext.current();
          break;
        case "turnFinished":
          setBusy(null);
          refreshContext.current();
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
      setContexts(await api.contextRecords(active.id, active.scope));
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
    const created = await api.createSession(workspace ? "project" : "temporary");
    activeId.current = created.id;
    setActive(created);
    await refreshSessions();
    return created;
  }, [active, refreshSessions, workspace]);

  const send = useCallback(async () => {
    const text = draft.trim();
    if (!text || busy || approvals.length > 0) {
      return;
    }
    setBusy("等待模型响应");
    setError(null);
    setDraft("");
    try {
      const session = await ensureSession();
      const updated = await api.sendMessage(session.id, text, session.scope);
      setActive(updated);
      setStreaming({});
      setApprovals([]);
      await refreshSessions();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [approvals.length, busy, draft, ensureSession, refreshSessions]);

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
    if (!inferPath.trim() || !inferInstruction.trim() || busy) {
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
        undefined,
        session.scope,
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
  }, [busy, ensureSession, inferInstruction, inferPath, refreshSessions]);

  const importFile = useCallback(async () => {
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
      const target: SessionRef = active
        ? { scope: active.scope, sessionId: active.id }
        : workspace
          ? { scope: "project" }
          : { scope: "temporary", sessionId: (await ensureSession()).id };
      const relative = await api.importWorkspaceFile(selected, target);
      insertReference(`[引用] ${relative}`);
      await loadContextData();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [active, ensureSession, insertReference, loadContextData, workspace]);

  const createSession = useCallback(
    async (scope: SessionScope) => {
      setBusy("正在新建会话");
      setError(null);
      try {
        const created = await api.createSession(scope);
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
    },
    [refreshSessions],
  );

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
    policy,
    tasks,
    diffs,
    previewDiff,
    diffPreview,
    clearDiffPreview: () => setDiffPreview(null),
    diffError,
    clearDiffError: () => setDiffError(null),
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
