import {
  commands,
  type AuthSnapshot,
  type BackupRowDto,
  type DagGraphDto,
  type ExecutionMode,
  type StartLoginResult,
  type RestoreTaskDto,
  type TaskDto,
  type TaskRunDto,
} from "@/lib/bindings";

import type {
  AppSnapshot,
  ApprovalAction,
  ApprovalRequest,
  ArtifactPreview,
  Catalog,
  Connection,
  ContextPolicy,
  ContextRecord,
  ConversationSession,
  DiffAttempt,
  DiffRecord,
  DeliverPlan,
  RowImpact,
  EngineKind,
  ExtractionBatchSummary,
  LanguagePreference,
  ModelEndpointView,
  ModelSettings,
  PolicyAction,
  ProjectPolicy,
  PromptCapabilities,
  PromptCapabilityInput,
  PromptCapabilityKind,
  PromptCapabilitySource,
  ReviewEntry,
  ReviewStatus,
  SnapshotUsage,
  DatasetRef,
  TestOutcome,
  ToolCategory,
  TraceGraph,
  TransformAttempt,
  TransformInput,
  TransformRecord,
  ProjectFile,
} from "@/lib/generated";

/** Structured error returned by every Tauri command. */
export type CommandError = { code?: string; message: string; retryable?: boolean };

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

/**
 * The generated bindings mark fields omitted by `skip_serializing_if` as
 * `| undefined`; the JSON Schema types spell the same absence as `| null`.
 * Runtime values are identical, so narrow the result to the canonical type
 * here instead of weakening every consumer to `undefined`.
 */
function same<T>(value: Promise<unknown>): Promise<T> {
  return value as Promise<T>;
}

/**
 * Thin aliases over the generated bindings: invocation names and argument
 * names come from the Rust surface, so a renamed or added command argument
 * fails `npm run check` instead of being dropped at runtime.
 */
export const api = {
  snapshot: () => same<AppSnapshot>(commands.appSnapshot()),
  selectEngine: (kind: EngineKind) => same<AppSnapshot>(commands.selectEngine(kind)),
  prepareEnvironment: () => same<AppSnapshot>(commands.prepareEnvironment()),
  openProject: (projectDir: string) => same<AppSnapshot>(commands.openProject(projectDir)),
  createProject: (projectDir: string, example?: string) =>
    same<AppSnapshot>(commands.createProject(projectDir, example ?? null)),
  clearProject: () => same<AppSnapshot>(commands.clearProject()),
  removeProject: (path: string) => same<AppSnapshot>(commands.removeProject(path)),
  importProjectFile: (source: string) => commands.importProjectFile(source),
  listProjectFiles: () => same<ProjectFile[]>(commands.listProjectFiles()),
  readArtifact: (path: string) => same<ArtifactPreview>(commands.readArtifact(path)),
  traceGraph: () => same<TraceGraph>(commands.traceGraph()),
  listTasks: () => same<TaskDto[]>(commands.listTasks()),
  createTask: (name: string, sessionId: string, template: string) =>
    same<TaskDto>(commands.createTask(name, sessionId, template)),
  updateTaskStatus: (taskId: string, target: string) => same<TaskDto>(commands.updateTaskStatus(taskId, target)),
  listTaskRunsByTask: (taskId: string) => same<TaskRunDto[]>(commands.listTaskRunsByTask(taskId)),
  listTransforms: () => same<TransformRecord[]>(commands.transformList()),
  previewTransform: (transformId: string, status?: ReviewStatus | null, limit?: number) =>
    same<ArtifactPreview>(commands.transformPreview(transformId, status ?? null, limit ?? null)),
  reviewTransformRows: (transformId: string, rowIds: string[], action: ReviewStatus, note?: string) =>
    same<TransformRecord>(commands.transformReviewRows(transformId, rowIds, action, note ?? null)),
  listReviewEntries: (transformId: string) => same<ReviewEntry[]>(commands.transformListReviewEntries(transformId)),
  deleteTask: (id: string) => same<void>(commands.deleteTask(id)),
  restoreSnapshot: (runId: string) => same<AppSnapshot>(commands.restoreSnapshot(runId)),
  snapshotUsage: () => same<SnapshotUsage>(commands.snapshotUsage()),

  createSession: () => same<ConversationSession>(commands.createSession()),
  loadSession: (sessionId: string) => same<ConversationSession>(commands.loadSession(sessionId)),
  contextRecords: (sessionId: string) => same<ContextRecord[]>(commands.contextRecords(sessionId)),
  promptCapabilities: (source?: PromptCapabilitySource) =>
    same<PromptCapabilities>(commands.promptCapabilities(source ?? null)),
  savePromptCapability: (input: PromptCapabilityInput) =>
    same<PromptCapabilities>(commands.savePromptCapability(input)),
  deletePromptCapability: (kind: PromptCapabilityKind, source: PromptCapabilitySource, slug: string) =>
    same<PromptCapabilities>(commands.deletePromptCapability(kind, source, slug)),
  sendMessage: (sessionId: string, text: string, skillIds: string[] = []) =>
    same<ConversationSession>(commands.sendMessage(sessionId, text, skillIds)),
  resolveApproval: (sessionId: string, callId: string, action: ApprovalAction) =>
    commands.resolveApproval(sessionId, callId, action),
  pendingApprovals: (sessionId: string) => same<ApprovalRequest[]>(commands.pendingApprovals(sessionId)),

  modelSettings: () => same<ModelSettings>(commands.modelSettings()),
  modelEndpointViews: () => same<ModelEndpointView[]>(commands.modelEndpointViews()),
  saveModelSettings: (settings: ModelSettings) => same<ModelSettings>(commands.saveModelSettings(settings)),
  saveModelCredential: (endpointId: string, apiKey: string) => commands.saveModelCredential(endpointId, apiKey),
  testModel: (endpointId: string) => same<TestOutcome>(commands.testModel(endpointId)),
  modelKeyHints: () => same<Record<string, string>>(commands.modelKeyHints()),

  connections: () => same<Connection[]>(commands.connections()),
  saveConnection: (connection: Connection, credential?: string) =>
    same<Connection[]>(commands.saveConnection(connection, credential ?? null)),
  deleteConnection: (id: string) => same<Connection[]>(commands.deleteConnection(id)),
  testConnection: (id: string) => same<TestOutcome>(commands.testConnection(id)),

  connectionGetCatalog: (connectionId: string) => same<Catalog | null>(commands.connectionGetCatalog(connectionId)),
  connectionDiscover: (connectionId: string) => same<Catalog>(commands.connectionDiscover(connectionId)),
  connectionExtract: (connectionId: string, resource: string) =>
    same<ExtractionBatchSummary>(commands.connectionExtract(connectionId, resource)),
  connectionListBatches: (connectionId?: string, resource?: string) =>
    same<ExtractionBatchSummary[]>(commands.connectionListBatches(connectionId ?? null, resource ?? null)),
  datasetTransform: (sql: string, inputs: TransformInput[], maxRows?: number) =>
    same<TransformAttempt>(commands.datasetTransform(sql, inputs, maxRows ?? null)),
  datasetDiff: (left: DatasetRef, right: DatasetRef, keyColumns?: string[]) =>
    same<DiffAttempt>(commands.datasetDiff(left, right, keyColumns ?? null)),
  datasetListDiffs: () => same<DiffRecord[]>(commands.datasetListDiffs()),
  datasetPreview: (table: DatasetRef) => same<ArtifactPreview>(commands.datasetPreview(table)),
  datasetPreviewDiff: (diffId: string) => same<ArtifactPreview>(commands.datasetPreviewDiff(diffId)),
  connectionDeleteBatch: (connectionId: string, resource: string, extractionId: string) =>
    same<ExtractionBatchSummary[]>(commands.connectionDeleteBatch(connectionId, resource, extractionId)),
  datasetDeleteDiff: (diffId: string) => same<DiffRecord[]>(commands.datasetDeleteDiff(diffId)),
  taskRunListPending: () => same<TaskRunDto[]>(commands.taskRunListPending()),
  /** The task's finalized DAG, for the graph panel; null before finalization. */
  taskGraph: (taskId: string) => same<DagGraphDto | null>(commands.taskGraph(taskId)),
  taskRunStart: (taskId: string, mode: ExecutionMode = "full") => same<TaskRunDto>(commands.taskRunStart(taskId, mode)),
  /** Runs the next node of a stepwise run and pauses again. */
  taskRunNext: (taskRunId: string) => same<TaskRunDto>(commands.taskRunNext(taskRunId)),
  /** Aborts a stepwise run paused between nodes (or a previewed run). */
  taskRunAbort: (taskRunId: string) => same<TaskRunDto>(commands.taskRunAbort(taskRunId)),
  taskRunPreview: (taskId: string) => same<TaskRunDto>(commands.taskRunPreview(taskId)),
  /** Approves one sink (load node) of a previewed run. */
  taskRunApprove: (taskRunId: string, nodeId: string, plan: DeliverPlan, approvedRowImpact: RowImpact) =>
    same<TaskRunDto>(commands.taskRunApprove(taskRunId, nodeId, plan, approvedRowImpact)),
  taskRunCancel: (taskRunId: string) => same<TaskRunDto>(commands.taskRunCancel(taskRunId)),
  restoreCreateTask: (backupId: string, connectionId: string | null) =>
    same<RestoreTaskDto>(commands.restoreCreateTask(backupId, connectionId)),
  backupList: () => same<BackupRowDto[]>(commands.backupList()),

  projectPolicy: () => same<ProjectPolicy>(commands.projectPolicy()),
  saveContextPolicy: (context: ContextPolicy) => same<ProjectPolicy>(commands.saveContextPolicy(context)),
  revokeGrant: (tool: string, target: string, category: ToolCategory) =>
    same<ProjectPolicy>(commands.revokeGrant(tool, target, category)),
  revokeConnectionGrant: (connectionId: string, resource: string, action: PolicyAction) =>
    same<ProjectPolicy>(commands.revokeConnectionGrant(connectionId, resource, action)),

  runModelInfer: (sessionId: string, inputPath: string, instruction: string, endpointId?: string) =>
    same<ConversationSession>(commands.runModelInfer(sessionId, endpointId ?? null, inputPath, instruction)),

  setLanguage: (preference: LanguagePreference) => same<AppSnapshot>(commands.setLanguage(preference)),

  oauthStatus: () => same<AuthSnapshot>(commands.oauthStatus()),
  oauthStartLogin: () => same<StartLoginResult>(commands.oauthStartLogin()),
  oauthHandleCallback: (deepLinkUrl: string) => same<AuthSnapshot>(commands.oauthHandleCallback(deepLinkUrl)),
  oauthLogout: () => commands.oauthLogout(),
};
