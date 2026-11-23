import type {
  ArtifactChange,
  DependencyKind,
  EngineKind,
  NetworkPolicy,
  ResourceLimits,
  SnapshotGranularity,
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

export function shortHash(hash: string): string {
  return hash.slice(0, 12);
}

export function limitSummary(limits: ResourceLimits): string {
  return `${formatBytes(limits.memoryBytes)} 内存 · ${limits.cpuCount} 核 · ${limits.timeLimitSeconds} 秒`;
}
