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
  ResourceKind,
  ResourceLimits,
  ReviewStatus,
  SnapshotGranularity,
  TableRef,
  ToolCategory,
  ToolStatus,
  TraceEdgeKind,
  WriteMode,
} from "@/lib/generated";

export const ENGINE_LABELS: Record<EngineKind, string> = {
  docker: "Docker",
  podman: "Podman",
};

const STEP_LABELS: Record<string, string> = {
  image: "基础镜像可用",
  mount: "工作区挂载与读写",
  "network-disabled": "网络可关闭",
  "network-enabled": "网络可开启",
  "resource-limits": "资源上限生效",
  "exit-code": "退出码回传",
};

export function stepLabel(id: string): string {
  return STEP_LABELS[id] ?? id;
}

export function networkLabel(policy: NetworkPolicy): string {
  return policy === "enabled" ? "执行期网络已放开" : "执行期无网络";
}

export function engineLabel(kind: EngineKind): string {
  return ENGINE_LABELS[kind];
}

export function changeLabel(change: ArtifactChange): string {
  return change === "created" ? "新增" : "修改";
}

export function granularityLabel(granularity: SnapshotGranularity): string {
  return granularity === "full" ? "全量" : granularity;
}

export function dependencyLabel(kind: DependencyKind): string {
  return kind === "python" ? "Python" : kind;
}

export function cacheStateLabel(hit: boolean): string {
  return hit ? "缓存命中" : "本次装配";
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

export function formatTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return iso;
  }
  return date.toLocaleString("zh-CN", { hour12: false });
}

/** Display name of a project directory, taken from its last path segment. */
export function projectName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

export function shortHash(hash: string): string {
  return hash.slice(0, 12);
}

export function limitSummary(limits: ResourceLimits): string {
  return `${formatBytes(limits.memoryBytes)} 内存 · ${limits.cpuCount} 核 · ${limits.timeLimitSeconds} 秒`;
}

const TOOL_LABELS: Record<string, string> = {
  "db.query": "数据库查询",
  "data.fetch": "外部数据抓取",
  "model.infer": "模型分析",
  "model.chat": "模型对话",
  "workspace.read": "读取工作区文件",
  "workspace.write": "写入工作区文件",
  "container.run": "容器执行",
};

export function toolLabel(tool: string): string {
  return TOOL_LABELS[tool] ?? tool;
}

const TOOL_STATUS_LABELS: Record<ToolStatus, string> = {
  pendingApproval: "待审批",
  running: "执行中",
  succeeded: "成功",
  failed: "失败",
  denied: "已拒绝",
};

export function toolStatusLabel(status: ToolStatus): string {
  return TOOL_STATUS_LABELS[status];
}

const ROLE_LABELS: Record<ChatRole, string> = {
  system: "系统",
  user: "你",
  assistant: "模型",
  tool: "工具",
};

export function roleLabel(role: ChatRole): string {
  return ROLE_LABELS[role];
}

const ACTION_LABELS: Record<ApprovalAction, string> = {
  allowOnce: "允许本次",
  allowProject: "项目内永久允许",
  deny: "拒绝",
};

export function actionLabel(action: ApprovalAction): string {
  return ACTION_LABELS[action];
}

export function policyActionLabel(action: PolicyAction): string {
  return action === "read" ? "读取" : "写入";
}

export function categoryLabel(category: ToolCategory): string {
  switch (category) {
    case "inboundRead":
      return "入站读取";
    case "outboundWrite":
      return "出站写入";
    case "localRead":
      return "本地读取";
    case "localWrite":
      return "本地写入";
    case "execute":
      return "容器执行";
  }
}

const CONNECTION_KIND_LABELS: Record<ConnectionKind, string> = {
  sqlite: "SQLite",
  postgres: "PostgreSQL",
  s3: "S3",
  http: "HTTP",
  snowflake: "Snowflake",
};

export function connectionKindLabel(kind: ConnectionKind): string {
  return CONNECTION_KIND_LABELS[kind];
}

const RESOURCE_KIND_LABELS: Record<ResourceKind, string> = {
  table: "表",
  objectPrefix: "对象前缀",
  httpResource: "HTTP 资源",
};

export function resourceKindLabel(kind: ResourceKind): string {
  return RESOURCE_KIND_LABELS[kind];
}

const WRITE_MODE_LABELS: Record<WriteMode, string> = {
  replace: "全量覆盖",
  append: "增量追加",
};

export function writeModeLabel(mode: WriteMode): string {
  return WRITE_MODE_LABELS[mode];
}

const EXTRACTION_STATUS_LABELS: Record<ExtractionStatus, string> = {
  committed: "已提交",
  failed: "失败",
};

export function extractionStatusLabel(status: ExtractionStatus): string {
  return EXTRACTION_STATUS_LABELS[status];
}

const DIFF_STATUS_LABELS: Record<DiffStatus, string> = {
  succeeded: "成功",
  failed: "失败",
};

const REVIEW_STATUS_LABELS: Record<ReviewStatus, string> = {
  pending: "待复核",
  accepted: "已接受",
  rejected: "已拒绝",
  deferred: "暂缓",
};

export function reviewStatusLabel(status: ReviewStatus): string {
  return REVIEW_STATUS_LABELS[status];
}

export function diffStatusLabel(status: DiffStatus): string {
  return DIFF_STATUS_LABELS[status];
}

export function tableRefLabel(table: TableRef): string {
  switch (table.kind) {
    case "extractionBatch":
      return `${table.resource} · ${table.extractionId}`;
    case "workspaceFile":
      return table.path;
    case "queryResult":
      return `查询结果 ${table.queryId}`;
  }
}

const CHECK_STATUS_LABELS: Record<CheckStatus, string> = {
  passed: "通过",
  failed: "不符合",
  error: "规则错误",
};

export function checkStatusLabel(status: CheckStatus): string {
  return CHECK_STATUS_LABELS[status];
}

const PREVIEW_KIND_LABELS: Record<PreviewKind, string> = {
  table: "表格",
  text: "文本",
  binary: "二进制",
};

export function previewKindLabel(kind: PreviewKind): string {
  return PREVIEW_KIND_LABELS[kind];
}

const TRACE_EDGE_LABELS: Record<TraceEdgeKind, string> = {
  consumed: "读入",
  produced: "产出",
  triggered: "触发",
  changed: "修改",
};

export function traceEdgeLabel(kind: TraceEdgeKind): string {
  return TRACE_EDGE_LABELS[kind];
}
