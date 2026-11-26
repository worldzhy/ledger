import { useEffect, useState } from "react";

import { useDataWorkbench } from "@/features/data/use-data-workbench";
import { api, errorMessage, type SessionRef } from "@/lib/api";
import type {
  ArtifactPreview,
  ConversationSummary,
  DiffRecord,
  ProjectPolicy,
  RepeatableTask,
  RunRecord,
  SessionScope,
  WorkspaceDataFile,
} from "@/lib/generated";

import type { ConversationSidePanelProps } from "./index";

export type ConversationSidebarOptions = {
  target: SessionRef | null;
  workspace: string | null;
  /** True while the conversation turn holds the session lock. */
  locked: boolean;
  loading: boolean;
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  policy: ProjectPolicy | null;
  activeRun: RunRecord | null;
  tasksRevision: number;
  openSession: (sessionId: string, scope: SessionScope) => Promise<void>;
  createSession: (scope: SessionScope) => Promise<void>;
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
  const workbench = useDataWorkbench(
    options.target ? { scope: options.target.scope, sessionId: options.target.sessionId } : undefined,
  );
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);

  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
  }, [options.activeSessionId]);

  function clearPreview() {
    setPreview(null);
    setPreviewError(null);
  }

  async function togglePreview(path: string) {
    if (preview?.path === path) {
      clearPreview();
      return;
    }
    if (!options.target) {
      return;
    }
    // Opening a file also brings the inspector forward on the preview tab.
    options.onInspectorTab("preview");
    setPreviewError(null);
    try {
      setPreview(await api.readArtifact(path, options.target));
    } catch (error) {
      setPreview(null);
      setPreviewError(errorMessage(error));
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
    target: options.target,
    workspace: options.workspace,
    policy: options.policy,
    busy: options.locked || workbench.busy !== null,
    loading: options.loading,
    session: {
      sessions: options.sessions,
      activeSessionId: options.activeSessionId,
      onOpenSession: (session) => void options.openSession(session.id, session.scope),
      onCreateSession: (scope) => void options.createSession(scope),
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

  return { panel, workbench, preview, previewError, togglePreview, clearPreview };
}
