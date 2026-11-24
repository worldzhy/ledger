import type { OutputStream } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

export function StreamBlock({ title, stream }: { title: string; stream: OutputStream }) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <span>{title}</span>
        <span>{formatBytes(stream.bytes)}</span>
      </div>
      {stream.inline !== null ? (
        <pre className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap">
          {stream.inline.length > 0 ? stream.inline : "（无输出）"}
        </pre>
      ) : (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
          内容超过 1 MiB，未通过进程间通道传输，已写入文件：
          <span className="ml-1 break-all font-mono">{stream.path}</span>
        </p>
      )}
    </div>
  );
}
