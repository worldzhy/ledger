import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type {
  ArtifactPreview,
  ConversationSession,
  DiffRecord,
  ProjectPolicy,
  RepeatableTask,
  ToolCallRecord,
  WorkspaceDataFile,
} from "@/lib/generated";
import { api, type SessionRef } from "@/lib/api";

type ContextDataOptions = {
  workspace: string | null;
  active: ConversationSession | null;
  onError: (message: string | null) => void;
  onBusy: (label: string | null) => void;
};

/**
 * Everything the context panel shows for the active session: workspace files,
 * policy, tasks and diff results. A session change clears the diff preview so
 * one session never shows another session's comparison.
 */
export function useContextData({ workspace, active, onError, onBusy }: ContextDataOptions) {
  const [dataFiles, setDataFiles] = useState<WorkspaceDataFile[] | null>(null);
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [diffPreview, setDiffPreview] = useState<ArtifactPreview | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);

  const activeScope = active?.scope;
  const activeSessionId = active?.id;

  /** Workspace used by the context panel: the active session, else the project. */
  const contextRef = useMemo<SessionRef | null>(() => {
    if (activeSessionId && activeScope) {
      return { scope: activeScope, sessionId: activeSessionId };
    }
    return workspace ? { scope: "project" } : null;
  }, [activeScope, activeSessionId, workspace]);

  // Agent events arrive through a listener registered once, so artifact reads
  // must look up the current target instead of closing over the first one.
  const targetRef = useRef<SessionRef | null>(null);
  useEffect(() => {
    targetRef.current = contextRef;
    setDiffPreview(null);
    setDiffError(null);
  }, [contextRef]);

  const reload = useCallback(async () => {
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
      onError(String(caught));
    }
  }, [contextRef, onError]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const previewDiff = useCallback(
    async (diffId: string) => {
      if (!contextRef) {
        return;
      }
      onBusy("正在读取对比结果");
      onError(null);
      try {
        setDiffPreview(await api.dataPreviewDiff(diffId, contextRef));
        setDiffError(null);
      } catch (caught) {
        setDiffPreview(null);
        setDiffError(String(caught));
      } finally {
        onBusy(null);
      }
    },
    [contextRef, onBusy, onError],
  );

  /** Auto-preview for a finished `data.diff` tool call. */
  const applyDiffRecord = useCallback(async (record: ToolCallRecord) => {
    const target = targetRef.current;
    if (record.status === "succeeded" && record.artifactPath && target) {
      try {
        setDiffPreview(await api.readArtifact(record.artifactPath, target));
        setDiffError(null);
      } catch (caught) {
        setDiffError(String(caught));
      }
    } else if (record.status !== "succeeded") {
      setDiffPreview(null);
      setDiffError(record.errorMessage ?? "对比失败");
    }
  }, []);

  return {
    contextRef,
    dataFiles,
    policy,
    tasks,
    diffs,
    reload,
    previewDiff,
    applyDiffRecord,
    diffPreview,
    diffError,
    clearDiffPreview: () => setDiffPreview(null),
    clearDiffError: () => setDiffError(null),
  };
}
