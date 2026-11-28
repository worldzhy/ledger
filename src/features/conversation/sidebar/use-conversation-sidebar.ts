import { useEffect, useRef, useState } from "react";

import { useDataWorkbench } from "@/features/data/use-data-workbench";
import { api, errorMessage } from "@/lib/api";
import type {
  ArtifactPreview,
  ConversationSummary,
  DiffRecord,
  ProjectPolicy,
  RepeatableTask,
  RunRecord,
  ProjectFile,
} from "@/lib/generated";

import type { ConversationSidePanelProps } from "./index";

export type ConversationSidebarOptions = {
  projectDir: string | null;
  /** True while the conversation turn holds the session lock. */
  locked: boolean;
  loading: boolean;
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  dataFiles: ProjectFile[] | null;
  diffs: DiffRecord[];
  policy: ProjectPolicy | null;
  activeRun: RunRecord | null;
  tasksRevision: number;
  openSession: (sessionId: string) => Promise<void>;
  createSession: () => Promise<void>;
  refreshSessions: () => Promise<void>;
  importFile: () => Promise<void>;
  insertReference: (text: string) => void;
  previewDiff: (diffId: string) => void;
  onRunTask: (task: RepeatableTask) => void;
  onOpenSettings: () => void;
  onInspectorTab: (tab: string) => void;
};

/**
 * Owns the sidebar's async state — the data workbench and the artifact
 * preview shared with the inspector — and hands conversation-view one typed
 * props object instead of a flat list of thirty-odd values.
 */
export function useConversationSidebar(options: ConversationSidebarOptions) {
  const workbench = useDataWorkbench();
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  // Monotonic request id so a stale fetch can never overwrite a newer one.
  const previewRequest = useRef(0);

  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
  }, [options.activeSessionId]);

  function clearPreview() {
    previewRequest.current += 1;
    setPreview(null);
    setPreviewError(null);
  }

  async function togglePreview(path: string) {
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

  async function renameSession(sessionId: string, title: string) {
    await api.renameSession(sessionId, title);
    await options.refreshSessions();
  }

  async function toggleSessionPinned(sessionId: string) {
    await api.toggleSessionPinned(sessionId);
    await options.refreshSessions();
  }

  const panel: ConversationSidePanelProps = {
    projectDir: options.projectDir,
    policy: options.policy,
    busy: options.locked || workbench.busy !== null,
    loading: options.loading,
    session: {
      sessions: options.sessions,
      activeSessionId: options.activeSessionId,
      onOpenSession: (session) => void options.openSession(session.id),
      onCreateSession: () => void options.createSession(),
      onRename: (sessionId, title) => void renameSession(sessionId, title),
      onTogglePinned: (sessionId) => void toggleSessionPinned(sessionId),
    },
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
      onPreviewDiff: options.previewDiff,
      onDiscoverOne: (connectionId) => void workbench.discoverOne(connectionId),
      onTestConnection: (connectionId) => void workbench.testConnection(connectionId),
      onExtractOne: (connectionId, resource) => void workbench.extractOne(connectionId, resource),
      onPreviewBatch: (batch) => void workbench.previewTable(batch),
      onOpenSettings: options.onOpenSettings,
    },
    sql: {
      batches: workbench.batches,
      queryAttempt: workbench.queryAttempt,
      onRunQuery: workbench.runQuery,
      onPreviewQuery: () => {
        if (workbench.preview?.value) {
          setPreview(workbench.preview.value);
          options.onInspectorTab("preview");
        }
      },
    },
    tasks: {
      activeRun: options.activeRun,
      revision: options.tasksRevision,
      onRun: options.onRunTask,
    },
  };

  return { panel, workbench, preview, previewError, previewLoading, togglePreview, clearPreview };
}
