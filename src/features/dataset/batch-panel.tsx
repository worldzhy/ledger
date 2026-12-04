import { Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useDictionary, useFormatTime, useLocale } from "@/i18n/locale";
import type { ExtractionBatchSummary } from "@/lib/generated";
import { extractionStatusLabel, formatBytes, writeModeLabel } from "@/lib/labels";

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
  const labels = useDictionary().labels;
  const dict = useDictionary().connection.batch;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  const formatTime = useFormatTime();
  return (
    <Card>
      <CardHeader className="flex-row items-start justify-between gap-3">
        <div className="space-y-1">
          <CardTitle>{dict.title}</CardTitle>
          <CardDescription>
            {selectedResource
              ? `${selectedResource} · ${batches.length} ${dict.forResource}`
              : `${dict.allResourcesTitle} · ${batches.length} ${dict.allResources}`}
          </CardDescription>
        </div>
        <Button size="sm" variant="outline" disabled={locked || disabled || !selectedResource} onClick={onExtract}>
          {dict.extract}
        </Button>
      </CardHeader>
      <CardContent className="space-y-2">
        {!selectedResource && <p className="text-xs text-muted-foreground">{dict.selectResourceFirst}</p>}
        {batches.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.empty}</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">{dict.columnBatch}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnStatus}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnRows}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnSize}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnWriteMode}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnStartedAt}</th>
                  <th className="px-3 py-2 font-medium">{dict.columnActions}</th>
                </tr>
              </thead>
              <tbody>
                {batches.map((batch) => (
                  <tr key={batch.extractionId} className="border-t">
                    <td className="px-3 py-2 font-mono break-all">{batch.extractionId}</td>
                    <td className="px-3 py-2">
                      <Badge variant={batch.status === "committed" ? "success" : "destructive"}>
                        {extractionStatusLabel(labels, batch.status)}
                      </Badge>
                    </td>
                    <td className="px-3 py-2">{batch.rowCount.toLocaleString(localeTag)}</td>
                    <td className="px-3 py-2">{formatBytes(batch.bytes)}</td>
                    <td className="px-3 py-2">{writeModeLabel(labels, batch.writeMode)}</td>
                    <td className="px-3 py-2">{formatTime(batch.startedAt)}</td>
                    <td className="px-3 py-2">
                      <div className="flex items-center gap-1">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={locked || batch.status !== "committed"}
                          onClick={() => onPreview(batch)}
                        >
                          {dict.preview}
                        </Button>
                        <Button size="sm" variant="ghost" disabled={locked || disabled} onClick={() => onDelete(batch)}>
                          <Trash2 />
                          {dict.delete}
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
