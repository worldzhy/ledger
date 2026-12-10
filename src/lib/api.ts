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
  EntryAction,
  ReviewEntry,
  SnapshotUsage,
  DatasetRef,
  TestOutcome,
  ToolCategory,
  TraceGraph,
  TransformAttempt,
  TransformInput,
  TransformRecord,
  TransformScript,
  GeneratedFile,
  ImportedFile,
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
  snapshot: () => same<AppSnapshot>(commands.appGetSnapshot()),
  selectEngine: (kind: EngineKind) => same<AppSnapshot>(commands.appSelectEngine(kind)),
  prepareEnvironment: () => same<AppSnapshot>(commands.appPrepareEnvironment()),
  openProject: (projectDir: string) => same<AppSnapshot>(commands.appOpenProject(projectDir)),
  createProject: (projectName: string, example?: string) =>
    same<AppSnapshot>(commands.projectCreate(projectName, example ?? null)),
  setProjectsRoot: (path: string) => same<AppSnapshot>(commands.appSetProjectsRoot(path)),
  clearProject: () => same<AppSnapshot>(commands.appClearProject()),
  removeProject: (path: string) => same<AppSnapshot>(commands.appRemoveProject(path)),
  importProjectFile: (source: string) => commands.projectImportFile(source),
  listImportedFiles: () => same<ImportedFile[]>(commands.projectListImportedFiles()),
  listGeneratedFiles: () => same<GeneratedFile[]>(commands.projectListGeneratedFiles()),
  readArtifact: (path: string, contentHash?: string) =>
    same<ArtifactPreview>(commands.projectReadArtifact(path, contentHash ?? null)),
  taskRunTraceGraph: (taskRunId: string) => same<TraceGraph>(commands.taskRunGetTraceGraph(taskRunId)),
  listTasks: () => same<TaskDto[]>(commands.taskList()),
  updateTaskDescription: (taskId: string, description: string, expectedDescriptionRevision: number) =>
    same<TaskDto>(commands.taskUpdateDescription(taskId, description, expectedDescriptionRevision)),
  confirmTaskDag: (taskId: string, expectedDescriptionRevision: number, expectedDagHash: string) =>
    same<TaskDto>(commands.taskConfirmDag(taskId, expectedDescriptionRevision, expectedDagHash)),
  createTask: (name: string, sessionId: string, template: string) =>
    same<TaskDto>(commands.taskCreate(name, sessionId, template)),
  updateTaskStatus: (taskId: string, target: string) => same<TaskDto>(commands.taskUpdateStatus(taskId, target)),
  setTaskPinned: (taskId: string, pinned: boolean) => same<TaskDto>(commands.taskSetPinned(taskId, pinned)),
  listTaskRunsByTask: (taskId: string) => same<TaskRunDto[]>(commands.taskRunListByTask(taskId)),
  listTransformScripts: () => same<TransformScript[]>(commands.transformScriptList()),
  readTransformScript: (scriptId: string) => same<string>(commands.transformScriptRead(scriptId)),
  listTransforms: () => same<TransformRecord[]>(commands.transformList()),
  previewTransform: (transformId: string, status?: string | null, limit?: number) =>
    same<ArtifactPreview>(commands.transformPreview(transformId, status ?? null, limit ?? null)),
  reviewTransformRows: (transformId: string, rowIds: string[], action: EntryAction, note?: string) =>
    same<TransformRecord>(commands.transformReviewRows(transformId, rowIds, action, note ?? null)),
  listReviewEntries: (transformId: string) => same<ReviewEntry[]>(commands.transformListReviewEntries(transformId)),
  deleteTask: (id: string) => same<void>(commands.taskDelete(id)),
  restoreSnapshot: (runId: string) => same<AppSnapshot>(commands.snapshotRestore(runId)),
  snapshotUsage: () => same<SnapshotUsage>(commands.snapshotGetUsage()),

  createSession: () => same<ConversationSession>(commands.conversationCreate()),
  loadSession: (sessionId: string) => same<ConversationSession>(commands.conversationLoad(sessionId)),
  contextRecords: (sessionId: string) => same<ContextRecord[]>(commands.conversationListContextRecords(sessionId)),
  promptCapabilities: (source?: PromptCapabilitySource) =>
    same<PromptCapabilities>(commands.policyListPromptCapabilities(source ?? null)),
  savePromptCapability: (input: PromptCapabilityInput) =>
    same<PromptCapabilities>(commands.policySavePromptCapability(input)),
  deletePromptCapability: (kind: PromptCapabilityKind, source: PromptCapabilitySource, slug: string) =>
    same<PromptCapabilities>(commands.policyDeletePromptCapability(kind, source, slug)),
  sendMessage: (sessionId: string, text: string, skillIds: string[] = []) =>
    same<ConversationSession>(commands.conversationSendMessage(sessionId, text, skillIds)),
  resolveApproval: (sessionId: string, callId: string, action: ApprovalAction) =>
    commands.conversationResolveApproval(sessionId, callId, action),
  pendingApprovals: (sessionId: string) =>
    same<ApprovalRequest[]>(commands.conversationListPendingApprovals(sessionId)),

  modelSettings: () => same<ModelSettings>(commands.modelGetSettings()),
  modelEndpointViews: () => same<ModelEndpointView[]>(commands.modelListEndpointViews()),
  saveModelSettings: (settings: ModelSettings) => same<ModelSettings>(commands.modelSaveSettings(settings)),
  saveModelCredential: (endpointId: string, apiKey: string) => commands.modelSaveCredential(endpointId, apiKey),
  testModel: (endpointId: string) => same<TestOutcome>(commands.modelTest(endpointId)),
  modelKeyHints: () => same<Record<string, string>>(commands.modelListKeyHints()),

  connections: () => same<Connection[]>(commands.connectionList()),
  saveConnection: (connection: Connection, credential?: string) =>
    same<Connection[]>(commands.connectionSave(connection, credential ?? null)),
  deleteConnection: (id: string) => same<Connection[]>(commands.connectionDelete(id)),
  testConnection: (id: string) => same<TestOutcome>(commands.connectionTest(id)),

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
  taskGraph: (taskId: string) => same<DagGraphDto | null>(commands.taskGetGraph(taskId)),
  taskRunStart: (taskId: string, mode: ExecutionMode = "full") => same<TaskRunDto>(commands.taskRunStart(taskId, mode)),
  /** Runs the next node of a stepwise run and pauses again. */
  taskRunNext: (taskRunId: string) => same<TaskRunDto>(commands.taskRunNext(taskRunId)),
  /** Aborts a stepwise run paused between nodes (or a previewed run). */
  taskRunAbort: (taskRunId: string) => same<TaskRunDto>(commands.taskRunAbort(taskRunId)),
  taskRunPreview: (taskId: string) => same<TaskRunDto>(commands.taskRunPreview(taskId)),
  /** Approves one sink (load node) of a previewed run. */
  taskRunApprove: (taskRunId: string, nodeId: string) => same<TaskRunDto>(commands.taskRunApprove(taskRunId, nodeId)),
  taskRunCancel: (taskRunId: string) => same<TaskRunDto>(commands.taskRunCancel(taskRunId)),
  restoreCreateTask: (backupId: string, connectionId: string | null) =>
    same<RestoreTaskDto>(commands.taskCreateRestore(backupId, connectionId)),
  backupList: () => same<BackupRowDto[]>(commands.backupList()),

  projectPolicy: () => same<ProjectPolicy>(commands.policyGet()),
  saveContextPolicy: (context: ContextPolicy) => same<ProjectPolicy>(commands.policySaveContext(context)),
  revokeGrant: (tool: string, target: string, category: ToolCategory) =>
    same<ProjectPolicy>(commands.policyRevokeGrant(tool, target, category)),
  revokeConnectionGrant: (connectionId: string, resource: string, action: PolicyAction) =>
    same<ProjectPolicy>(commands.policyRevokeConnectionGrant(connectionId, resource, action)),

  runModelInfer: (sessionId: string, inputPath: string, instruction: string, endpointId?: string) =>
    same<ConversationSession>(commands.modelInfer(sessionId, endpointId ?? null, inputPath, instruction)),

  setLanguage: (preference: LanguagePreference) => same<AppSnapshot>(commands.appSetLanguage(preference)),

  oauthStatus: () => same<AuthSnapshot>(commands.oauthGetStatus()),
  oauthStartLogin: () => same<StartLoginResult>(commands.oauthStartLogin()),
  oauthHandleCallback: (deepLinkUrl: string) => same<AuthSnapshot>(commands.oauthHandleCallback(deepLinkUrl)),
  oauthLogout: () => commands.oauthLogout(),
};
