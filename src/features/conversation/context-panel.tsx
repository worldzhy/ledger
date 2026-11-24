import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import type { ContextRecord } from "@/lib/generated";
import { formatBytes, formatTime } from "@/lib/labels";

export function ContextPanel({
  contexts,
  onClose,
}: {
  contexts: ContextRecord[] | null;
  onClose: () => void;
}) {
  return (
    <div className="space-y-2 rounded-md border bg-muted/20 p-3">
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs text-muted-foreground">
          模型实际收到的内容清单；只含元数据与哈希，数据行不会进入上下文。
        </p>
        <Button size="sm" variant="ghost" onClick={onClose}>
          收起
        </Button>
      </div>
      {contexts === null && (
        <p className="text-xs text-muted-foreground">正在读取…</p>
      )}
      {contexts?.length === 0 && (
        <p className="text-xs text-muted-foreground">还没有模型调用。</p>
      )}
      {contexts?.map((record) => (
        <div
          key={`${record.recordedAt}-${record.hash}`}
          className="space-y-1 rounded-md border bg-card px-3 py-2 text-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="outline">{record.layers}</Badge>
            <span className="font-medium">{record.endpoint}</span>
            <span className="font-mono text-muted-foreground">
              {record.model}
            </span>
            <span className="text-muted-foreground">
              {formatTime(record.recordedAt)}
            </span>
          </div>
          <div className="text-muted-foreground">
            {record.files} 个文件 · {formatBytes(record.bytes)} · 规则{" "}
            {record.rulesVersion} · 哈希{" "}
            <span className="font-mono">{record.hash.slice(0, 12)}</span>
          </div>
        </div>
      ))}
    </div>
  );
}
