import type {
  ApprovalAction,
  ArtifactChange,
  ChatRole,
  CheckStatus,
  ConnectionKind,
  DependencyKind,
  DiffStatus,
  EngineKind,
  ExtractionStatus,
  NetworkPolicy,
  PolicyAction,
  PreviewKind,
  ResolutionState,
  ResourceKind,
  ResourceLimits,
  ReviewState,
  SnapshotGranularity,
  DatasetRef,
  ToolCategory,
  ToolStatus,
  TraceEdgeKind,
  WriteMode,
} from "@/lib/generated";
import type { AppCopy } from "@/i18n/types";

type Dict = AppCopy["labels"];

/** Names that are proper nouns, identical in every locale. */
const ENGINE_LABELS: Record<EngineKind, string> = {
  docker: "Docker",
  podman: "Podman",
};

const CONNECTION_KIND_LABELS: Record<ConnectionKind, string> = {
  sqlite: "SQLite",
  postgres: "PostgreSQL",
  s3: "S3",
  http: "HTTP",
  snowflake: "Snowflake",
  mcp: "MCP",
};

export function stepLabel(dict: Dict, id: string): string {
  return dict.steps[id] ?? id;
}

export function networkLabel(dict: Dict, policy: NetworkPolicy): string {
  return policy === "enabled" ? dict.networkEnabled : dict.networkDisabled;
}

export function engineLabel(kind: EngineKind): string {
  return ENGINE_LABELS[kind];
}

export function changeLabel(dict: Dict, change: ArtifactChange): string {
  return change === "created" ? dict.changeCreated : dict.changeModified;
}

export function granularityLabel(granularity: SnapshotGranularity): string {
  return granularity === "full" ? "Full" : granularity;
}

export function dependencyLabel(kind: DependencyKind): string {
  return kind === "python" ? "Python" : kind;
}

export function cacheStateLabel(dict: Dict, hit: boolean): string {
  return hit ? dict.cacheHit : dict.cacheMiss;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : 1)} ${units[unit]}`;
}

/** Display name of a project directory, taken from its last path segment. */
export function projectName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

export function shortHash(hash: string): string {
  return hash.slice(0, 12);
}

export function limitSummary(dict: Dict, limits: ResourceLimits): string {
  const { memory, cpu, time } = dict.limitSummary;
  return `${formatBytes(limits.memoryBytes)} ${memory} · ${limits.cpuCount} ${cpu} · ${limits.timeLimitSeconds} ${time}`;
}

export function toolLabel(dict: Dict, tool: string): string {
  return dict.tools[tool] ?? tool;
}

export function toolStatusLabel(dict: Dict, status: ToolStatus): string {
  return dict.toolStatus[status];
}

export function roleLabel(dict: Dict, role: ChatRole): string {
  return dict.role[role];
}

export function actionLabel(dict: Dict, action: ApprovalAction): string {
  return dict.action[action];
}

export function policyActionLabel(dict: Dict, action: PolicyAction): string {
  return action === "read" ? dict.policyActionRead : dict.policyActionWrite;
}

export function categoryLabel(dict: Dict, category: ToolCategory): string {
  return dict.toolCategory[category];
}

export function connectionKindLabel(kind: ConnectionKind): string {
  return CONNECTION_KIND_LABELS[kind];
}

export function resourceKindLabel(dict: Dict, kind: ResourceKind): string {
  return dict.resourceKind[kind];
}

export function writeModeLabel(dict: Dict, mode: WriteMode): string {
  return dict.writeMode[mode];
}

export function extractionStatusLabel(dict: Dict, status: ExtractionStatus): string {
  return dict.extractionStatus[status];
}

export function reviewStateLabel(dict: Dict, state: ReviewState): string {
  return dict.reviewState[state];
}

export function resolutionStateLabel(dict: Dict, state: ResolutionState): string {
  return dict.resolutionState[state];
}

export function diffStatusLabel(dict: Dict, status: DiffStatus): string {
  return dict.diffStatus[status];
}

export function tableRefLabel(dict: Dict, table: DatasetRef): string {
  switch (table.kind) {
    case "extractionBatch":
      return `${table.resource} · ${table.extractionId}`;
    case "projectFile":
      return table.path;
    case "transformResult":
      return `${dict.tableRefTransformResult} ${table.transformId}`;
    case "backup":
      return `${dict.tableRefBackup} ${table.backupId}`;
  }
}

export function checkStatusLabel(dict: Dict, status: CheckStatus): string {
  return dict.checkStatus[status];
}

export function previewKindLabel(dict: Dict, kind: PreviewKind): string {
  return dict.previewKind[kind];
}

export function traceEdgeLabel(dict: Dict, kind: TraceEdgeKind): string {
  return dict.traceEdge[kind];
}
