import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import { useDictionary } from "@/i18n/locale";
import type {
  AgentEvent,
  ApprovalAction,
  ApprovalRequest,
  ChatMessage,
  ContextRecord,
  ConversationSession,
  ToolCallRecord,
} from "@/lib/generated";
import { api, errorMessage } from "@/lib/api";

import { useAgentStream } from "./use-agent-stream";
import { useContextData } from "./use-context-data";

const AGENT_EVENT = "conversation://event";

export function useConversation({
  projectDir,
  disabled,
  onTurnEnd,
  onTasksChanged,
  onDagChanged,
}: {
  projectDir: string | null;
  disabled: boolean;
  onTurnEnd?: () => void;
  onTasksChanged?: () => void;
  onDagChanged?: (taskId: string) => void;
}) {
  const [active, setActive] = useState<ConversationSession | null>(null);
  const [draft, setDraft] = useState("");
  const [referenceInsertionRevision, setReferenceInsertionRevision] = useState(0);
  const [inferOpen, setInferOpen] = useState(false);
  const [inferPath, setInferPath] = useState("");
  const [inferInstruction, setInferInstruction] = useState("");
  const [contextOpen, setContextOpen] = useState(false);
  const [contexts, setContexts] = useState<ContextRecord[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [capabilitiesRevision, setCapabilitiesRevision] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [restoreCardOpen, setRestoreCardOpen] = useState(false);
  const activeId = useRef<string | null>(null);
  const bottom = useRef<HTMLDivElement | null>(null);
  const dict = useDictionary().conversation.busy;

  const stream = useAgentStream();
  const contextData = useContextData({ projectDir, active, onError: setError, onBusy: setBusy });

  const activate = useCallback(
    (session: ConversationSession, pending: ApprovalRequest[]) => {
      activeId.current = session.id;
      setActive(session);
      stream.reset(pending);
      setContexts(null);
    },
    [stream.reset],
  );

  const insertReference = useCallback((text: string) => {
    setDraft((current) => (current.trim().length > 0 ? `${current.replace(/\s+$/, "")}\n${text} ` : `${text} `));
    setReferenceInsertionRevision((current) => current + 1);
  }, []);

  const openSession = useCallback(
    async (sessionId: string) => {
      setBusy(dict.loadingSession);
      setError(null);
      try {
        const session = await api.loadSession(sessionId);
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
      if (
        (record?.tool === "task.update_description" ||
          record?.tool === "task.update_dag" ||
          record?.tool === "task.finalize") &&
        record.status === "succeeded"
      ) {
        onTasksChanged?.();
      }
      if (record?.tool === "task.update_dag" && record.status === "succeeded") {
        onDagChanged?.(record.target);
      }
      if (record?.tool === "dataset.diff") {
        void contextData.applyDiffRecord(record);
      }
      void contextData.reload();
    },
    onTurnFinished: () => {
      setBusy(null);
      void contextData.reload();
      onTurnEnd?.();
    },
    onFailed: (message: string | null) => {
      setError(message ?? dict.turnFailed);
      setBusy(null);
    },
  };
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
      setContexts(await api.contextRecords(active.id));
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
    if (!projectDir) {
      throw new Error("select a project first");
    }
    const created = await api.createSession();
    activeId.current = created.id;
    setActive(created);
    return created;
  }, [active, projectDir]);

  const send = useCallback(
    async (skillIds: string[] = []) => {
      const text = draft.trim();
      if (!text || busy || stream.approvals.length > 0) {
        return;
      }
      setBusy(dict.waitingModel);
      setError(null);
      setDraft("");
      try {
        const session = await ensureSession();
        const updated = await api.sendMessage(session.id, text, skillIds);
        setActive(updated);
        stream.beginTurn();
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [busy, draft, ensureSession, stream.approvals.length, stream.beginTurn],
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
    setBusy(dict.waitingApproval);
    setError(null);
    try {
      const session = await ensureSession();
      const updated = await api.runModelInfer(session.id, inferPath.trim(), inferInstruction.trim(), undefined);
      setActive(updated);
      setInferOpen(false);
      setInferPath("");
      setInferInstruction("");
      stream.setApprovals([]);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [busy, ensureSession, inferInstruction, inferPath, stream.setApprovals]);

  const importFile = useCallback(async () => {
    const selected = await open({
      multiple: true,
      directory: false,
      title: dict.importDialogTitle,
    });
    const files = Array.isArray(selected) ? selected : typeof selected === "string" ? [selected] : [];
    if (files.length === 0) {
      return;
    }
    setBusy(files.length > 1 ? dict.importFiles.replace("{count}", String(files.length)) : dict.importOneFile);
    setError(null);
    try {
      const imported = [];
      for (const file of files) {
        imported.push(await api.importProjectFile(file));
      }
      insertReference(
        imported
          .map((file) => `${dict.referencePrefix} importedFile:${file.importedFileId}@${file.contentHash}`)
          .join("\n"),
      );
      await contextData.reload();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [contextData.reload, insertReference]);

  const createSession = useCallback(async () => {
    setBusy(dict.creatingSession);
    setError(null);
    try {
      const created = await api.createSession();
      activeId.current = created.id;
      setActive(created);
      stream.reset([]);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [stream.reset]);

  return {
    active,
    streaming: stream.streaming,
    approvals: stream.approvals,
    records: stream.records,
    capabilitiesRevision,
    draft,
    setDraft,
    referenceInsertionRevision,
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
    restoreCardOpen,
    openRestoreCard: () => setRestoreCardOpen(true),
    closeRestoreCard: () => setRestoreCardOpen(false),
    clearError: () => setError(null),
    importedFiles: contextData.importedFiles,
    generatedFiles: contextData.generatedFiles,
    refreshContext: contextData.reload,
    policy: contextData.policy,
    diffs: contextData.diffs,
    runDiff: contextData.runDiff,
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
