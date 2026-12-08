import { useEffect, useRef, useState } from "react";

import { useDatasetWorkbench } from "@/features/dataset/use-dataset-workbench";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { api, errorMessage } from "@/lib/api";
import type { BackupRowDto, ProjectFile } from "@/lib/bindings";
import type { ArtifactPreview, DatasetRef, DiffRecord } from "@/lib/generated";

import type { ConversationSidePanelProps } from "./index";

export type ConversationSidebarOptions = {
  projectDir: string | null;
  /** True while the conversation turn holds the session lock. */
  locked: boolean;
  loading: boolean;
  dataFiles: ProjectFile[] | null;
  diffs: DiffRecord[];
  tasksRevision: number;
  importFile: () => Promise<void>;
  insertReference: (text: string) => void;
  previewDiff: (diffId: string) => void;
  onNewTask: () => void;
  onOpenSession: (sessionId: string) => void;
  onOpenSettings: () => void;
  onInspectorTab: (tab: string) => void;
  onOpenScript: (selection: ScriptSelection) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
  onClearScriptSelection: () => void;
};

/**
 * Owns the sidebar's async state — the data workbench and the artifact
 * preview shared with the inspector — and hands conversation-view one typed
 * props object instead of a flat list of thirty-odd values.
 */
export function useConversationSidebar(options: ConversationSidebarOptions) {
  const workbench = useDatasetWorkbench();
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [backups, setBackups] = useState<BackupRowDto[]>([]);
  // Monotonic request id so a stale fetch can never overwrite a newer one.
  const previewRequest = useRef(0);

  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
    setBackups([]);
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
    return () => {
      active = false;
    };
  }, [options.projectDir]);

  function clearPreview() {
    previewRequest.current += 1;
    setPreview(null);
    setPreviewError(null);
  }

  async function togglePreview(path: string) {
    options.onClearScriptSelection();
    if (preview?.path === path) {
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
      const result = await api.readArtifact(path);
      // Drop a response that lost the race to a newer request or a clear.
      if (requestId !== previewRequest.current) {
        return;
      }
      setPreview(result);
    } catch (error) {
      if (requestId !== previewRequest.current) {
        return;
      }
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
      dataFiles: options.dataFiles,
      diffs: options.diffs,
      connections: workbench.connections,
      catalogs: workbench.catalogs,
      batches: workbench.batches,
      testResults: workbench.testResults,
      onImport: () => void options.importFile(),
      onInsert: options.insertReference,
      onPreview: (path) => void togglePreview(path),
      onPreviewDiff: (diffId) => {
        options.onClearScriptSelection();
        options.previewDiff(diffId);
      },
      onDiscoverOne: (connectionId) => void workbench.discoverOne(connectionId),
      onTestConnection: (connectionId) => void workbench.testConnection(connectionId),
      onExtractOne: (connectionId, resource) => void workbench.extractOne(connectionId, resource),
      onPreviewBatch: (batch) => {
        options.onClearScriptSelection();
        options.onInspectorTab("preview");
        void workbench.previewTable(batch);
      },
      onOpenSettings: options.onOpenSettings,
    },
    parquet: {
      batches: workbench.batches,
      backups,
    },
    scripts: {
      refreshKey: `${options.tasksRevision}:${workbench.queryAttempt?.record.transformId ?? ""}`,
      onOpenScript: options.onOpenScript,
    },
    tasks: {
      revision: options.tasksRevision,
      onNewTask: options.onNewTask,
      onOpenSession: options.onOpenSession,
      onOpenScript: options.onOpenScript,
      onPreviewDataset: options.onPreviewDataset,
    },
  };

  return { panel, workbench, preview, previewError, previewLoading, togglePreview, clearPreview };
}
