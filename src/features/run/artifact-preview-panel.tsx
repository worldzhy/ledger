import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import type { ArtifactPreview } from "@/lib/generated";
import { formatBytes, previewKindLabel } from "@/lib/labels";

export function ArtifactPreviewPanel({ preview, onClose }: { preview: ArtifactPreview; onClose: () => void }) {
  const labels = useDictionary().labels;
  const dict = useDictionary().run.preview;
  return (
    <div className="space-y-2 rounded-md border p-3">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="break-all font-mono text-xs">{preview.path}</div>
          <div className="text-xs text-muted-foreground">
            {formatBytes(preview.bytes)}
            {preview.truncated ? dict.truncated : ""}
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Badge variant="outline">{previewKindLabel(labels, preview.kind)}</Badge>
          <Button size="sm" variant="ghost" onClick={onClose}>
            {dict.close}
          </Button>
        </div>
      </div>
      {preview.kind === "table" ? (
        preview.headers.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.noTable}</p>
        ) : (
          <div className="max-h-80 overflow-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="sticky top-0 bg-muted text-muted-foreground">
                <tr>
                  {preview.headers.map((header, index) => (
                    <th key={`${header}-${index}`} className="whitespace-nowrap px-3 py-2 font-medium">
                      {header}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {preview.rows.map((row, rowIndex) => (
                  <tr key={rowIndex} className="border-t">
                    {preview.headers.map((_, cellIndex) => (
                      <td key={cellIndex} className="whitespace-nowrap px-3 py-2 font-mono">
                        {row[cellIndex] ?? ""}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )
      ) : preview.kind === "text" ? (
        <pre className="max-h-80 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap">
          {preview.text ?? ""}
        </pre>
      ) : (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.binary}</p>
      )}
    </div>
  );
}
