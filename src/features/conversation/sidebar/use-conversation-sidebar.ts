import { useEffect, useRef, useState } from "react";

import { useDatasetWorkbench } from "@/features/dataset/use-dataset-workbench";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { api, errorMessage } from "@/lib/api";
import type { BackupRowDto, TransformRecord } from "@/lib/bindings";
import type { ArtifactPreview, DatasetRef, DiffRecord, GeneratedFile, ImportedFile } from "@/lib/generated";

import type { ConversationSidePanelProps } from "./index";

export type ConversationSidebarOptions = {
  projectDir: string | null;
  /** True while the conversation turn holds the session lock. */
  locked: boolean;
  loading: boolean;
  importedFiles: ImportedFile[] | null;
  generatedFiles: GeneratedFile[];
  diffs: DiffRecord[];
  tasksRevision: number;
  selectedTaskId: string | null;
  importFile: () => Promise<void>;
  insertReference: (text: string) => void;
  previewDiff: (diffId: string) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
  onNewTask: () => void;
  onOpenTask: (taskId: string) => void;
  onOpenSettings: () => void;
  onInspectorTab: (tab: string) => void;
  onOpenScript: (selection: ScriptSelection) => void;
  onClearScriptSelection: () => void;
  onClearRunComparison: () => void;
};

/**
 * Owns the sidebar's async state — the data workbench and the artifact
 * preview shared with the inspector — and hands conversation-view one typed
 * props object instead of a flat list of thirty-odd values.
 */
export function useConversationSidebar(options: ConversationSidebarOptions) {
  const workbench = useDatasetWorkbench(options.projectDir);
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [backups, setBackups] = useState<BackupRowDto[]>([]);
  const [transforms, setTransforms] = useState<TransformRecord[]>([]);
  // Monotonic request id so a stale fetch can never overwrite a newer one.
  const previewRequest = useRef(0);
  const previewIdentity = useRef<{ path: string; contentHash?: string } | null>(null);

  useEffect(() => {
    previewRequest.current += 1;
    previewIdentity.current = null;
    setPreview(null);
    setPreviewError(null);
    setBackups([]);
    setTransforms([]);
  }, [options.projectDir]);

  useEffect(() => {
    if (!options.projectDir) {
      return;
    }
    let active = true;
    api
      .backupList()
      .then((rows) => {
        if (active) setBackups(rows);
      })
      .catch(() => {
        if (active) setBackups([]);
      });
    api
      .listTransforms()
      .then((rows) => {
        if (active) setTransforms(rows);
      })
      .catch(() => {
        if (active) setTransforms([]);
      });
    return () => {
      active = false;
    };
  }, [options.projectDir, options.tasksRevision, workbench.queryAttempt?.record.transformId]);

  function clearPreview() {
    previewRequest.current += 1;
    previewIdentity.current = null;
    setPreview(null);
    setPreviewError(null);
  }

  async function togglePreview(path: string, contentHash?: string) {
    options.onClearScriptSelection();
    options.onClearRunComparison();
    const current = previewIdentity.current;
    if (current?.path === path && current.contentHash === contentHash) {
      clearPreview();
      return;
    }
    if (!options.projectDir) {
      return;
    }
    const requestId = ++previewRequest.current;
    // Opening a file also brings the inspector forward on the preview tab.
    options.onInspectorTab("preview");
    setPreviewError(null);
    setPreviewLoading(true);
    try {
      const result = await api.readArtifact(path, contentHash);
      // Drop a response that lost the race to a newer request or a clear.
      if (requestId !== previewRequest.current) {
        return;
      }
      previewIdentity.current = { path, contentHash };
      setPreview(result);
    } catch (error) {
      if (requestId !== previewRequest.current) {
        return;
      }
      previewIdentity.current = null;
      setPreview(null);
      setPreviewError(errorMessage(error));
    } finally {
      if (requestId === previewRequest.current) {
        setPreviewLoading(false);
      }
    }
  }

  const panel: ConversationSidePanelProps = {
    projectDir: options.projectDir,
    busy: options.locked || workbench.busy !== null,
    loading: options.loading,
    data: {
      importedFiles: options.importedFiles,
      generatedFiles: options.generatedFiles,
      diffs: options.diffs,
      connections: workbench.connections,
      catalogs: workbench.catalogs,
      batches: workbench.batches,
      transforms,
      testResults: workbench.testResults,
      onImport: () => void options.importFile(),
      onInsert: options.insertReference,
      onPreview: (path, contentHash) => void togglePreview(path, contentHash),
      onPreviewDiff: (diffId) => {
        options.onClearScriptSelection();
        options.onClearRunComparison();
        options.previewDiff(diffId);
      },
      onPreviewDataset: options.onPreviewDataset,
      onDiscoverOne: (connectionId) => void workbench.discoverOne(connectionId),
      onTestConnection: (connectionId) => void workbench.testConnection(connectionId),
      onExtractOne: (connectionId, resource) => void workbench.extractOne(connectionId, resource),
      onPreviewBatch: (batch) => {
        options.onClearScriptSelection();
        options.onClearRunComparison();
        options.onInspectorTab("preview");
        void workbench.previewTable(batch);
      },
      onOpenSettings: options.onOpenSettings,
    },
    parquet: {
      batches: workbench.batches,
      backups,
      onPreview: options.onPreviewDataset,
    },
    scripts: {
      refreshKey: `${options.tasksRevision}:${workbench.queryAttempt?.record.transformId ?? ""}`,
      onOpenScript: options.onOpenScript,
    },
    tasks: {
      revision: options.tasksRevision,
      selectedTaskId: options.selectedTaskId,
      onNewTask: options.onNewTask,
      onOpenTask: options.onOpenTask,
    },
  };

  return { panel, workbench, preview, previewError, previewLoading, togglePreview, clearPreview };
}
