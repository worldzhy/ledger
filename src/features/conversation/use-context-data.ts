import { useCallback, useEffect, useState } from "react";

import { useDictionary } from "@/i18n/locale";
import { executeDatasetDiff } from "@/features/dataset/dataset-diff";
import type {
  ArtifactPreview,
  ConversationSession,
  DatasetRef,
  DiffRecord,
  GeneratedFile,
  ImportedFile,
  ProjectPolicy,
  ToolCallRecord,
} from "@/lib/generated";
import { api, errorMessage } from "@/lib/api";

type ContextDataOptions = {
  projectDir: string | null;
  active: ConversationSession | null;
  onError: (message: string | null) => void;
  onBusy: (label: string | null) => void;
};

/**
 * Everything the context panel shows for the active session: imported and
 * generated files, policy and diff results. A session change clears the preview so
 * one session never shows another session's comparison.
 */
export function useContextData({ projectDir, active, onError, onBusy }: ContextDataOptions) {
  const dict = useDictionary().conversation.busy;
  const [importedFiles, setImportedFiles] = useState<ImportedFile[] | null>(null);
  const [generatedFiles, setGeneratedFiles] = useState<GeneratedFile[]>([]);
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
    if (!projectDir) {
      setImportedFiles([]);
      setGeneratedFiles([]);
      setPolicy(null);
      setDiffs([]);
      return;
    }
    try {
      const [nextImportedFiles, nextGeneratedFiles, nextPolicy, nextDiffs] = await Promise.all([
        api.listImportedFiles(),
        api.listGeneratedFiles(),
        api.projectPolicy(),
        api.datasetListDiffs(),
      ]);
      setImportedFiles(nextImportedFiles);
      setGeneratedFiles(nextGeneratedFiles);
      setPolicy(nextPolicy);
      setDiffs(nextDiffs);
    } catch (caught) {
      onError(errorMessage(caught));
    }
  }, [onError, projectDir]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const runDiff = useCallback(async (left: DatasetRef, right: DatasetRef, keyColumns: string[]) => {
    const { attempt, diffs } = await executeDatasetDiff(left, right, keyColumns);
    setDiffs(diffs);
    return attempt;
  }, []);

  const previewDiff = useCallback(
    async (diffId: string) => {
      if (!projectDir) {
        return;
      }
      onBusy(dict.loadingDiffResult);
      onError(null);
      try {
        setDiffPreview(await api.datasetPreviewDiff(diffId));
        setDiffError(null);
      } catch (caught) {
        setDiffPreview(null);
        setDiffError(errorMessage(caught));
      } finally {
        onBusy(null);
      }
    },
    [onBusy, onError, projectDir],
  );

  /** Auto-preview for a finished `dataset.diff` tool call. */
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
    importedFiles,
    generatedFiles,
    policy,
    diffs,
    reload,
    runDiff,
    previewDiff,
    applyDiffRecord,
    diffPreview,
    diffError,
    clearDiffPreview: () => setDiffPreview(null),
    clearDiffError: () => setDiffError(null),
  };
}
