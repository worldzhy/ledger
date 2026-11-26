import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import type {
  AgentEvent,
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ContextRecord,
  ConversationSession,
  SessionScope,
  ToolCallRecord,
} from "@/lib/generated";
import { api, errorMessage, type SessionRef } from "@/lib/api";

import { useAgentStream } from "./use-agent-stream";
import { useContextData } from "./use-context-data";
import { useSessionList } from "./use-session-list";

const AGENT_EVENT = "agent://event";

export function useConversation({
  workspace,
  disabled,
  onTurnEnd,
  onTasksChanged,
}: {
  workspace: string | null;
  disabled: boolean;
  onTurnEnd?: () => void;
  onTasksChanged?: () => void;
}) {
  const [active, setActive] = useState<ConversationSession | null>(null);
  const [draft, setDraft] = useState("");
  const [inferOpen, setInferOpen] = useState(false);
  const [inferPath, setInferPath] = useState("");
  const [inferInstruction, setInferInstruction] = useState("");
  const [contextOpen, setContextOpen] = useState(false);
  const [contexts, setContexts] = useState<ContextRecord[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [capabilitiesRevision, setCapabilitiesRevision] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const activeId = useRef<string | null>(null);
  const bottom = useRef<HTMLDivElement | null>(null);

  const stream = useAgentStream();
  const contextData = useContextData({ workspace, active, onError: setError, onBusy: setBusy });

  const activate = useCallback(
    (session: ConversationSession, pending: ApprovalRequest[]) => {
      activeId.current = session.id;
      setActive(session);
      stream.reset(pending);
      setContexts(null);
    },
    [stream.reset],
  );

  const clearActive = useCallback(() => {
    setActive(null);
    stream.reset([]);
  }, [stream.reset]);

  const {
    sessions,
    loading,
    refresh: refreshSessions,
  } = useSessionList({
    activeId,
    onOpen: activate,
    onEmpty: clearActive,
    onError: setError,
  });

  const insertReference = useCallback((text: string) => {
    setDraft((current) => (current.trim().length > 0 ? `${current.replace(/\s+$/, "")}\n${text}` : text));
  }, []);

  const openSession = useCallback(
    async (sessionId: string, scope: SessionScope) => {
      setBusy("正在读取会话");
      setError(null);
      try {
        const session = await api.loadSession(sessionId, scope);
        const pending = await api.pendingApprovals(sessionId);
        activate(session, pending);
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [activate],
  );

  const handlers = {
    onMessage: (message: ChatMessage) => {
      setActive((current) => (current ? { ...current, messages: mergeMessage(current.messages, message) } : current));
    },
    onToolFinished: (record: ToolCallRecord | null) => {
      if (record?.tool === "skill.create" && record.status === "succeeded") {
        setCapabilitiesRevision((current) => current + 1);
      }
      if (record?.tool === "task.create" && record.status === "succeeded") {
        onTasksChanged?.();
      }
      if (record?.tool === "data.diff") {
        void contextData.applyDiffRecord(record);
      }
      void contextData.reload();
    },
    onTurnFinished: () => {
      setBusy(null);
      void contextData.reload();
      // Runs and workspace output change during a turn; refresh the snapshot so
      // the run list and lineage see them without a restart.
      onTurnEnd?.();
    },
    onFailed: (message: string | null) => {
      setError(message ?? "本轮执行失败");
      setBusy(null);
    },
  };
  // The listener is registered once, so it reads the latest handlers instead of
  // capturing the ones from the first render.
  const handlersRef = useRef(handlers);
  useEffect(() => {
    handlersRef.current = handlers;
  });

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<AgentEvent>(AGENT_EVENT, (event) => {
      const payload = event.payload;
      if (payload.sessionId !== activeId.current) {
        return;
      }
      stream.apply(payload, handlersRef.current);
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      unlisten?.();
    };
  }, [stream.apply]);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [active?.messages.length, stream.streaming]);

  const loadContexts = useCallback(async () => {
    if (!active) {
      return;
    }
    try {
      setContexts(await api.contextRecords(active.id, active.scope));
    } catch (caught) {
      setError(errorMessage(caught));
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
    if (!workspace) {
      throw new Error("select a project first");
    }
    const created = await api.createSession("project");
    activeId.current = created.id;
    setActive(created);
    await refreshSessions();
    return created;
  }, [active, refreshSessions, workspace]);

  const send = useCallback(
    async (skillIds: string[] = []) => {
      const text = draft.trim();
      if (!text || busy || stream.approvals.length > 0) {
        return;
      }
      setBusy("等待模型响应");
      setError(null);
      setDraft("");
      try {
        const session = await ensureSession();
        const updated = await api.sendMessage(session.id, text, session.scope, skillIds);
        setActive(updated);
        stream.beginTurn();
        await refreshSessions();
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [busy, draft, ensureSession, refreshSessions, stream.approvals.length, stream.beginTurn],
  );

  const decide = useCallback(
    async (id: string, action: ApprovalAction) => {
      if (!active) {
        return;
      }
      setError(null);
      try {
        await api.resolveApproval(active.id, id, action);
        stream.setApprovals((current) => current.filter((item) => item.id !== id));
      } catch (caught) {
        setError(errorMessage(caught));
      }
    },
    [active, stream.setApprovals],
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
      stream.setApprovals([]);
      await refreshSessions();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [busy, ensureSession, inferInstruction, inferPath, refreshSessions, stream.setApprovals]);

  const importFile = useCallback(async () => {
    const selected = await open({
      multiple: true,
      directory: false,
      title: "选择要引用的数据文件",
    });
    const files = Array.isArray(selected) ? selected : typeof selected === "string" ? [selected] : [];
    if (files.length === 0) {
      return;
    }
    setBusy(files.length > 1 ? `正在导入 ${files.length} 个文件` : "正在导入文件");
    setError(null);
    try {
      const target: SessionRef = active ? { scope: active.scope, sessionId: active.id } : { scope: "project" };
      const imported: string[] = [];
      for (const file of files) {
        imported.push(await api.importWorkspaceFile(file, target));
      }
      insertReference(imported.map((relative) => `[引用] ${relative}`).join("\n"));
      await contextData.reload();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [active, contextData.reload, ensureSession, insertReference, workspace]);

  const createSession = useCallback(
    async (scope: SessionScope) => {
      setBusy("正在新建会话");
      setError(null);
      try {
        const created = await api.createSession(scope);
        activeId.current = created.id;
        setActive(created);
        stream.reset([]);
        await refreshSessions();
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [refreshSessions, stream.reset],
  );

  return {
    sessions,
    active,
    streaming: stream.streaming,
    approvals: stream.approvals,
    records: stream.records,
    capabilitiesRevision,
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
    clearError: () => setError(null),
    loading,
    dataFiles: contextData.dataFiles,
    refreshContext: contextData.reload,
    policy: contextData.policy,
    diffs: contextData.diffs,
    previewDiff: contextData.previewDiff,
    diffPreview: contextData.diffPreview,
    clearDiffPreview: contextData.clearDiffPreview,
    diffError: contextData.diffError,
    clearDiffError: contextData.clearDiffError,
    bottom,
    locked: disabled || busy !== null,
    openSession,
    send,
    decide,
    infer,
    importFile,
    insertReference,
    createSession,
    refresh: refreshSessions,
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
