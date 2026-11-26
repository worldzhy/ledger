import { invoke } from "@tauri-apps/api/core";

import type {
  AnalysisRecord,
  AppSnapshot,
  ApprovalAction,
  ApprovalRequest,
  ArtifactPreview,
  Catalog,
  Connection,
  ContextPolicy,
  ContextRecord,
  ConversationSession,
  ConversationSummary,
  DiffAttempt,
  DiffRecord,
  EngineKind,
  ExtractionBatchSummary,
  ModelEndpointView,
  ModelSettings,
  PolicyAction,
  ProjectPolicy,
  PromptCapabilities,
  PromptCapabilityInput,
  PromptCapabilityKind,
  PromptCapabilitySource,
  QueryAttempt,
  QueryInput,
  RepeatableTask,
  ReviewEntry,
  ReviewStatus,
  SnapshotUsage,
  WorkspaceDataFile,
  TableRef,
  TaskAnalysisSpec,
  TaskRunOutcome,
  TestOutcome,
  ToolCategory,
  TraceGraph,
} from "@/lib/generated";

/** Structured error returned by every Tauri command. */
export type CommandError = { code?: string; message: string; retryable: boolean };

/** Message to display for an error thrown by `invoke`. */
export function errorMessage(caught: unknown): string {
  if (typeof caught === "string") {
    return caught;
  }
  if (caught && typeof caught === "object" && "message" in caught) {
    const { message } = caught as { message?: unknown };
    if (typeof message === "string" && message.length > 0) {
      return message;
    }
  }
  return String(caught);
}

/** Normalizes anything thrown by `invoke` into the structured error shape. */
export function commandError(caught: unknown): CommandError {
  if (caught && typeof caught === "object") {
    const value = caught as Partial<CommandError>;
    if (typeof value.message === "string" && value.message.length > 0) {
      return {
        code: typeof value.code === "string" ? value.code : "command_failed",
        message: value.message,
        retryable: value.retryable === true,
      };
    }
  }
  return { code: "command_failed", message: errorMessage(caught), retryable: false };
}

export const api = {
  snapshot: () => invoke<AppSnapshot>("app_snapshot"),
  selectEngine: (kind: EngineKind) => invoke<AppSnapshot>("select_engine", { kind }),
  prepareEnvironment: () => invoke<AppSnapshot>("prepare_environment"),
  setWorkspace: (workspace: string) => invoke<AppSnapshot>("set_workspace", { workspace }),
  createProject: (workspace: string) => invoke<AppSnapshot>("create_project", { workspace }),
  clearWorkspace: () => invoke<AppSnapshot>("clear_workspace"),
  removeProject: (path: string) => invoke<AppSnapshot>("remove_project", { path }),
  importWorkspaceFile: (source: string) => invoke<string>("import_workspace_file", { source }),
  workspaceDataFiles: () => invoke<WorkspaceDataFile[]>("workspace_data_files"),
  runTask: (id: string) => invoke<TaskRunOutcome>("run_task", { id }),
  retryAnalysis: (analysisId: string) => invoke<TaskRunOutcome>("retry_analysis", { analysisId }),
  readArtifact: (path: string) => invoke<ArtifactPreview>("read_artifact", { path }),
  traceGraph: () => invoke<TraceGraph>("trace_graph"),
  listTasks: () => invoke<RepeatableTask[]>("list_tasks"),
  listAnalyses: () => invoke<AnalysisRecord[]>("list_analyses"),
  previewAnalysis: (analysisId: string, status?: ReviewStatus | null, limit?: number) =>
    invoke<ArtifactPreview>("preview_analysis", { analysisId, status: status ?? null, limit: limit ?? null }),
  reviewAnalysisRows: (analysisId: string, rowIds: string[], action: ReviewStatus, note?: string) =>
    invoke<AnalysisRecord>("review_analysis_rows", { analysisId, rowIds, action, note: note ?? null }),
  listReviewEntries: (analysisId: string) => invoke<ReviewEntry[]>("list_review_entries", { analysisId }),
  saveTask: (runId: string, name: string, analysis?: TaskAnalysisSpec) =>
    invoke<RepeatableTask[]>("save_task", { runId, name, analysis }),
  deleteTask: (id: string) => invoke<RepeatableTask[]>("delete_task", { id }),
  restoreSnapshot: (runId: string) => invoke<AppSnapshot>("restore_snapshot", { runId }),
  snapshotUsage: () => invoke<SnapshotUsage>("snapshot_usage"),

  listSessions: () => invoke<ConversationSummary[]>("list_sessions"),
  createSession: () => invoke<ConversationSession>("create_session"),
  loadSession: (sessionId: string) => invoke<ConversationSession>("load_session", { sessionId }),
  renameSession: (sessionId: string, title: string) =>
    invoke<ConversationSession>("rename_session", { sessionId, title }),
  toggleSessionPinned: (sessionId: string) => invoke<ConversationSession>("toggle_session_pinned", { sessionId }),
  contextRecords: (sessionId: string) => invoke<ContextRecord[]>("context_records", { sessionId }),
  promptCapabilities: (source?: PromptCapabilitySource) =>
    invoke<PromptCapabilities>("prompt_capabilities", { source: source ?? null }),
  savePromptCapability: (input: PromptCapabilityInput) =>
    invoke<PromptCapabilities>("save_prompt_capability", { input }),
  deletePromptCapability: (kind: PromptCapabilityKind, source: PromptCapabilitySource, slug: string) =>
    invoke<PromptCapabilities>("delete_prompt_capability", { kind, source, slug }),
  sendMessage: (sessionId: string, text: string, skillIds: string[] = []) =>
    invoke<ConversationSession>("send_message", { sessionId, text, skillIds }),
  resolveApproval: (sessionId: string, callId: string, action: ApprovalAction) =>
    invoke<void>("resolve_approval", { sessionId, callId, action }),
  pendingApprovals: (sessionId: string) => invoke<ApprovalRequest[]>("pending_approvals", { sessionId }),

  modelSettings: () => invoke<ModelSettings>("model_settings"),
  modelEndpointViews: () => invoke<ModelEndpointView[]>("model_endpoint_views"),
  saveModelSettings: (settings: ModelSettings) => invoke<ModelSettings>("save_model_settings", { settings }),
  saveModelCredential: (endpointId: string, apiKey: string) =>
    invoke<void>("save_model_credential", { endpointId, apiKey }),
  testModel: (endpointId: string) => invoke<TestOutcome>("test_model", { endpointId }),
  modelKeyHints: () => invoke<Record<string, string>>("model_key_hints"),

  connections: () => invoke<Connection[]>("connections"),
  saveConnection: (connection: Connection, credential?: string) =>
    invoke<Connection[]>("save_connection", { connection, credential }),
  deleteConnection: (id: string) => invoke<Connection[]>("delete_connection", { id }),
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
  dataQuery: (sql: string, inputs: QueryInput[], maxRows?: number) =>
    invoke<QueryAttempt>("data_query", { sql, inputs, maxRows: maxRows ?? null }),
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
