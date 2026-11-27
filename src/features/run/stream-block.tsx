import { useDictionary } from "@/i18n/locale";
import type { OutputStream } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

export function StreamBlock({ title, stream }: { title: string; stream: OutputStream }) {
  const dict = useDictionary().run.stream;
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <span>{title}</span>
        <span>{formatBytes(stream.bytes)}</span>
      </div>
      {stream.inline !== null ? (
        <pre className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap">
          {stream.inline.length > 0 ? stream.inline : dict.emptyOutput}
        </pre>
      ) : (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
          {dict.tooLarge}
          <span className="ml-1 break-all font-mono">{stream.path}</span>
        </p>
      )}
    </div>
  );
}
