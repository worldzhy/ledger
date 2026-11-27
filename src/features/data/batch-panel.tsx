import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useDictionary, useLocale } from "@/i18n/locale";
import type { ExtractionBatchSummary } from "@/lib/generated";
import { extractionStatusLabel, formatBytes, formatTime, writeModeLabel } from "@/lib/labels";

type Props = {
  batches: ExtractionBatchSummary[];
  selectedResource: string | null;
  locked: boolean;
  disabled: boolean;
  onExtract: () => void;
  onPreview: (batch: ExtractionBatchSummary) => void;
  onDelete: (batch: ExtractionBatchSummary) => void;
};

export function BatchPanel({ batches, selectedResource, locked, disabled, onExtract, onPreview, onDelete }: Props) {
  const copy = useDictionary().data.batch;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  return (
    <Card>
      <CardHeader className="flex-row items-start justify-between gap-3">
        <div className="space-y-1">
          <CardTitle>{copy.title}</CardTitle>
          <CardDescription>
            {selectedResource
              ? `${selectedResource} · ${batches.length} ${copy.forResource}`
              : `全部资源 · ${batches.length} ${copy.allResources}`}
          </CardDescription>
        </div>
        <Button size="sm" variant="outline" disabled={locked || disabled || !selectedResource} onClick={onExtract}>
          {copy.extract}
        </Button>
      </CardHeader>
      <CardContent className="space-y-2">
        {!selectedResource && <p className="text-xs text-muted-foreground">{copy.selectResourceFirst}</p>}
        {batches.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{copy.empty}</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">{copy.columnBatch}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnStatus}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnRows}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnSize}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnWriteMode}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnStartedAt}</th>
                  <th className="px-3 py-2 font-medium">{copy.columnActions}</th>
                </tr>
              </thead>
              <tbody>
                {batches.map((batch) => (
                  <tr key={batch.extractionId} className="border-t">
                    <td className="px-3 py-2 font-mono break-all">{batch.extractionId}</td>
                    <td className="px-3 py-2">
                      <Badge variant={batch.status === "committed" ? "success" : "destructive"}>
                        {extractionStatusLabel(batch.status)}
                      </Badge>
                    </td>
                    <td className="px-3 py-2">{batch.rowCount.toLocaleString(localeTag)}</td>
                    <td className="px-3 py-2">{formatBytes(batch.bytes)}</td>
                    <td className="px-3 py-2">{writeModeLabel(batch.writeMode)}</td>
                    <td className="px-3 py-2">{formatTime(batch.startedAt)}</td>
                    <td className="px-3 py-2">
                      <div className="flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || batch.status !== "committed"}
                          onClick={() => onPreview(batch)}
                        >
                          {copy.preview}
                        </Button>
                        <Button size="sm" variant="ghost" disabled={locked || disabled} onClick={() => onDelete(batch)}>
                          <Trash2 />
                          {copy.delete}
                        </Button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
