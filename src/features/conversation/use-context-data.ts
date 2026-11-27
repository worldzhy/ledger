import { useCallback, useEffect, useState } from "react";

import { useDictionary } from "@/i18n/locale";
import type {
  ArtifactPreview,
  ConversationSession,
  DiffRecord,
  ProjectPolicy,
  ToolCallRecord,
  WorkspaceDataFile,
} from "@/lib/generated";
import { api, errorMessage } from "@/lib/api";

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
  const dict = useDictionary().conversation.busy;
  const [dataFiles, setDataFiles] = useState<WorkspaceDataFile[] | null>(null);
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [diffPreview, setDiffPreview] = useState<ArtifactPreview | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);

  const activeSessionId = active?.id;

  useEffect(() => {
    setDiffPreview(null);
    setDiffError(null);
  }, [activeSessionId]);

  const reload = useCallback(async () => {
    if (!workspace) {
      setDataFiles([]);
      setPolicy(null);
      setDiffs([]);
      return;
    }
    try {
      const [files, nextPolicy, nextDiffs] = await Promise.all([
        api.workspaceDataFiles(),
        api.projectPolicy(),
        api.dataDiffs(),
      ]);
      setDataFiles(files);
      setPolicy(nextPolicy);
      setDiffs(nextDiffs);
    } catch (caught) {
      onError(errorMessage(caught));
    }
  }, [onError, workspace]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const previewDiff = useCallback(
    async (diffId: string) => {
      if (!workspace) {
        return;
      }
      onBusy(dict.loadingDiffResult);
      onError(null);
      try {
        setDiffPreview(await api.dataPreviewDiff(diffId));
        setDiffError(null);
      } catch (caught) {
        setDiffPreview(null);
        setDiffError(errorMessage(caught));
      } finally {
        onBusy(null);
      }
    },
    [onBusy, onError, workspace],
  );

  /** Auto-preview for a finished `data.diff` tool call. */
  const applyDiffRecord = useCallback(async (record: ToolCallRecord) => {
    if (record.status === "succeeded" && record.artifactPath) {
      try {
        setDiffPreview(await api.readArtifact(record.artifactPath));
        setDiffError(null);
      } catch (caught) {
        setDiffError(errorMessage(caught));
      }
    } else if (record.status !== "succeeded") {
      setDiffPreview(null);
      setDiffError(record.errorMessage ?? dict.diffFailed);
    }
  }, []);

  return {
    dataFiles,
    policy,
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
