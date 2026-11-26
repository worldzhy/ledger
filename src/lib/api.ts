import { invoke } from "@tauri-apps/api/core";

import type {
  AnalysisRecord,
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
  RunRecord,
  RunRequest,
  SessionScope,
  SnapshotUsage,
  WorkspaceDataFile,
  TableRef,
  TaskAnalysisSpec,
  TaskRunOutcome,
  TestOutcome,
  ToolCategory,
  TraceGraph,
} from "@/lib/generated";

/** Locates a session-scoped workspace: a project workspace or a scratch one. */
export type SessionRef = { scope: SessionScope; sessionId?: string | null };

function refArgs(ref?: SessionRef) {
  return { scope: ref?.scope ?? null, sessionId: ref?.sessionId ?? null };
}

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

/** Whether repeating the failed command may succeed. */
export function isRetryable(caught: unknown): boolean {
  return (
    !!caught &&
    typeof caught === "object" &&
    "retryable" in caught &&
    (caught as { retryable?: unknown }).retryable === true
  );
}

export const api = {
  snapshot: () => invoke<AppSnapshot>("app_snapshot"),
  selectEngine: (kind: EngineKind) => invoke<AppSnapshot>("select_engine", { kind }),
  prepareEnvironment: () => invoke<AppSnapshot>("prepare_environment"),
  setWorkspace: (workspace: string) => invoke<AppSnapshot>("set_workspace", { workspace }),
  createProject: (workspace: string) => invoke<AppSnapshot>("create_project", { workspace }),
  clearWorkspace: () => invoke<AppSnapshot>("clear_workspace"),
  removeProject: (path: string) => invoke<AppSnapshot>("remove_project", { path }),
  importWorkspaceFile: (source: string, ref?: SessionRef) =>
    invoke<string>("import_workspace_file", { source, ...refArgs(ref) }),
  workspaceDataFiles: (ref?: SessionRef) => invoke<WorkspaceDataFile[]>("workspace_data_files", refArgs(ref)),
  run: (request: RunRequest) => invoke<RunRecord>("run_command", { request }),
  runTask: (id: string) => invoke<TaskRunOutcome>("run_task", { id }),
  retryAnalysis: (analysisId: string) => invoke<TaskRunOutcome>("retry_analysis", { analysisId }),
  readArtifact: (path: string, ref?: SessionRef) => invoke<ArtifactPreview>("read_artifact", { path, ...refArgs(ref) }),
  traceGraph: () => invoke<TraceGraph>("trace_graph"),
  listTasks: (ref?: SessionRef) => invoke<RepeatableTask[]>("list_tasks", refArgs(ref)),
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

  listSessions: (scope: SessionScope = "project") => invoke<ConversationSummary[]>("list_sessions", { scope }),
  createSession: (scope: SessionScope = "project") => invoke<ConversationSession>("create_session", { scope }),
  loadSession: (sessionId: string, scope: SessionScope = "project") =>
    invoke<ConversationSession>("load_session", { sessionId, scope }),
  renameSession: (sessionId: string, title: string) =>
    invoke<ConversationSession>("rename_session", { sessionId, title }),
  toggleSessionPinned: (sessionId: string) => invoke<ConversationSession>("toggle_session_pinned", { sessionId }),
  contextRecords: (sessionId: string, scope: SessionScope = "project") =>
    invoke<ContextRecord[]>("context_records", { sessionId, scope }),
  promptCapabilities: (source?: PromptCapabilitySource) =>
    invoke<PromptCapabilities>("prompt_capabilities", { source: source ?? null }),
  savePromptCapability: (input: PromptCapabilityInput) =>
    invoke<PromptCapabilities>("save_prompt_capability", { input }),
  deletePromptCapability: (kind: PromptCapabilityKind, source: PromptCapabilitySource, slug: string) =>
    invoke<PromptCapabilities>("delete_prompt_capability", { kind, source, slug }),
  sendMessage: (sessionId: string, text: string, scope: SessionScope = "project", skillIds: string[] = []) =>
    invoke<ConversationSession>("send_message", { sessionId, text, scope, skillIds }),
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

  connections: (ref?: SessionRef) => invoke<ConnectionProfile[]>("connections", refArgs(ref)),
  saveConnection: (connection: ConnectionProfile, credential?: string, ref?: SessionRef) =>
    invoke<ConnectionProfile[]>("save_connection", { connection, credential, ...refArgs(ref) }),
  deleteConnection: (id: string, ref?: SessionRef) =>
    invoke<ConnectionProfile[]>("delete_connection", { id, ...refArgs(ref) }),
  testConnection: (id: string, ref?: SessionRef) => invoke<TestOutcome>("test_connection", { id, ...refArgs(ref) }),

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
  dataDiffs: (ref?: SessionRef) => invoke<DiffRecord[]>("data_diffs", { ...refArgs(ref) }),
  dataPreview: (table: TableRef) => invoke<ArtifactPreview>("data_preview", { table }),
  dataPreviewDiff: (diffId: string, ref?: SessionRef) =>
    invoke<ArtifactPreview>("data_preview_diff", { diffId, ...refArgs(ref) }),
  dataDeleteBatch: (connectionId: string, resource: string, extractionId: string) =>
    invoke<ExtractionBatchSummary[]>("data_delete_batch", { connectionId, resource, extractionId }),
  dataDeleteDiff: (diffId: string) => invoke<DiffRecord[]>("data_delete_diff", { diffId }),

  projectPolicy: (ref?: SessionRef) => invoke<ProjectPolicy>("project_policy", refArgs(ref)),
  saveContextPolicy: (context: ContextPolicy, ref?: SessionRef) =>
    invoke<ProjectPolicy>("save_context_policy", { context, ...refArgs(ref) }),
  revokeGrant: (tool: string, target: string, category: ToolCategory, ref?: SessionRef) =>
    invoke<ProjectPolicy>("revoke_grant", { tool, target, category, ...refArgs(ref) }),
  revokeConnectionGrant: (connectionId: string, resource: string, action: PolicyAction, ref?: SessionRef) =>
    invoke<ProjectPolicy>("revoke_connection_grant", {
      connectionId,
      resource,
      action,
      ...refArgs(ref),
    }),

  runModelInfer: (
    sessionId: string,
    inputPath: string,
    instruction: string,
    endpointId?: string,
    scope: SessionScope = "project",
  ) =>
    invoke<ConversationSession>("run_model_infer", {
      sessionId,
      endpointId: endpointId ?? null,
      inputPath,
      instruction,
      scope,
    }),
};
