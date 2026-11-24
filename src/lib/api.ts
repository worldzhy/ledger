import { invoke } from "@tauri-apps/api/core";

import type {
  AppSnapshot,
  ApprovalAction,
  ApprovalRequest,
  ArtifactPreview,
  Catalog,
  ConnectionProfile,
  ContextPolicy,
  ContextRecord,
  ConversationSession,
  ConversationSummary,
  DiffAttempt,
  DiffRecord,
  EngineKind,
  ExtractionBatchSummary,
  ModelSettings,
  PolicyAction,
  ProjectPolicy,
  RepeatableTask,
  RunRecord,
  RunRequest,
  WorkspaceDataFile,
  TableRef,
  TestOutcome,
  ToolCategory,
  TraceGraph,
} from "@/lib/generated";

export const api = {
  snapshot: () => invoke<AppSnapshot>("app_snapshot"),
  selectEngine: (kind: EngineKind) => invoke<AppSnapshot>("select_engine", { kind }),
  prepareEnvironment: () => invoke<AppSnapshot>("prepare_environment"),
  setWorkspace: (workspace: string) => invoke<AppSnapshot>("set_workspace", { workspace }),
  importWorkspaceFile: (source: string) => invoke<string>("import_workspace_file", { source }),
  workspaceDataFiles: () => invoke<WorkspaceDataFile[]>("workspace_data_files"),
  run: (request: RunRequest) => invoke<RunRecord>("run_command", { request }),
  readArtifact: (path: string) => invoke<ArtifactPreview>("read_artifact", { path }),
  traceGraph: () => invoke<TraceGraph>("trace_graph"),
  listTasks: () => invoke<RepeatableTask[]>("list_tasks"),
  saveTask: (runId: string, name: string) => invoke<RepeatableTask[]>("save_task", { runId, name }),
  deleteTask: (id: string) => invoke<RepeatableTask[]>("delete_task", { id }),
  restoreSnapshot: (runId: string) => invoke<AppSnapshot>("restore_snapshot", { runId }),

  listSessions: () => invoke<ConversationSummary[]>("list_sessions"),
  createSession: () => invoke<ConversationSession>("create_session"),
  loadSession: (sessionId: string) => invoke<ConversationSession>("load_session", { sessionId }),
  contextRecords: (sessionId: string) => invoke<ContextRecord[]>("context_records", { sessionId }),
  sendMessage: (sessionId: string, text: string) => invoke<ConversationSession>("send_message", { sessionId, text }),
  resolveApproval: (sessionId: string, callId: string, action: ApprovalAction) =>
    invoke<void>("resolve_approval", { sessionId, callId, action }),
  pendingApprovals: (sessionId: string) => invoke<ApprovalRequest[]>("pending_approvals", { sessionId }),

  modelSettings: () => invoke<ModelSettings>("model_settings"),
  saveModelSettings: (settings: ModelSettings) => invoke<ModelSettings>("save_model_settings", { settings }),
  saveModelCredential: (endpointId: string, apiKey: string) =>
    invoke<void>("save_model_credential", { endpointId, apiKey }),
  testModel: (endpointId: string) => invoke<TestOutcome>("test_model", { endpointId }),

  connections: () => invoke<ConnectionProfile[]>("connections"),
  saveConnection: (connection: ConnectionProfile, credential?: string) =>
    invoke<ConnectionProfile[]>("save_connection", { connection, credential }),
  deleteConnection: (id: string) => invoke<ConnectionProfile[]>("delete_connection", { id }),
  testConnection: (id: string) => invoke<TestOutcome>("test_connection", { id }),

  dataCatalog: (connectionId: string) => invoke<Catalog | null>("data_catalog", { connectionId }),
  dataDiscover: (connectionId: string) => invoke<Catalog>("data_discover", { connectionId }),
  dataExtract: (connectionId: string, resource: string) =>
    invoke<ExtractionBatchSummary>("data_extract", { connectionId, resource }),
  dataBatches: (connectionId?: string, resource?: string) =>
    invoke<ExtractionBatchSummary[]>("data_batches", {
      connectionId: connectionId ?? null,
      resource: resource ?? null,
    }),
  dataDiff: (left: TableRef, right: TableRef, keyColumns?: string[]) =>
    invoke<DiffAttempt>("data_diff", { left, right, keyColumns: keyColumns ?? null }),
  dataDiffs: () => invoke<DiffRecord[]>("data_diffs"),
  dataPreview: (table: TableRef) => invoke<ArtifactPreview>("data_preview", { table }),
  dataPreviewDiff: (diffId: string) => invoke<ArtifactPreview>("data_preview_diff", { diffId }),
  dataDeleteBatch: (connectionId: string, resource: string, extractionId: string) =>
    invoke<ExtractionBatchSummary[]>("data_delete_batch", { connectionId, resource, extractionId }),
  dataDeleteDiff: (diffId: string) => invoke<DiffRecord[]>("data_delete_diff", { diffId }),

  projectPolicy: () => invoke<ProjectPolicy>("project_policy"),
  saveContextPolicy: (context: ContextPolicy) => invoke<ProjectPolicy>("save_context_policy", { context }),
  revokeGrant: (tool: string, target: string, category: ToolCategory) =>
    invoke<ProjectPolicy>("revoke_grant", { tool, target, category }),
  revokeConnectionGrant: (connectionId: string, resource: string, action: PolicyAction) =>
    invoke<ProjectPolicy>("revoke_connection_grant", {
      connectionId,
      resource,
      action,
    }),

  runModelInfer: (sessionId: string, inputPath: string, instruction: string, endpointId?: string) =>
    invoke<ConversationSession>("run_model_infer", {
      sessionId,
      endpointId: endpointId ?? null,
      inputPath,
      instruction,
    }),
};
