import { Archive, Database, Workflow } from "lucide-react";
import { useEffect, useState } from "react";

import { useDictionary, useFormatTime, useLocale } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { BackupRowDto, DatasetRef, ExtractionBatchSummary, TransformRecord } from "@/lib/bindings";
import { formatBytes } from "@/lib/labels";

export type ParquetPanelProps = {
  batches: ExtractionBatchSummary[];
  backups: BackupRowDto[];
  onPreview: (dataset: DatasetRef) => void;
};

type SidebarDict = ReturnType<typeof useDictionary>["conversation"]["sidebar"]["parquet"];

type FormatTimeFn = (iso: string) => string;

function BatchRow({
  batch,
  dict,
  localeTag,
  formatTime,
  onPreview,
}: {
  batch: ExtractionBatchSummary;
  dict: SidebarDict;
  localeTag: string;
  formatTime: FormatTimeFn;
  onPreview: (dataset: DatasetRef) => void;
}) {
  return (
    <button
      type="button"
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      onClick={() => onPreview(batch.table)}
    >
      <div className="flex items-center gap-1.5">
        <Database className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{batch.resource}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">{formatTime(batch.startedAt)}</span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">
        {batch.connectionId} · {batch.rowCount.toLocaleString(localeTag)} {dict.rowsUnit} · {formatBytes(batch.bytes)}
      </p>
    </button>
  );
}

function BackupRow({
  backup,
  formatTime,
  onPreview,
}: {
  backup: BackupRowDto;
  formatTime: FormatTimeFn;
  onPreview: (dataset: DatasetRef) => void;
}) {
  return (
    <button
      type="button"
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      onClick={() => onPreview({ kind: "backup", backupId: backup.backupId, sha256: backup.fileHash })}
    >
      <div className="flex items-center gap-1.5">
        <Archive className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{backup.targetTable}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">{formatTime(backup.finishedAt)}</span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">{backup.connectionId ?? "—"}</p>
    </button>
  );
}

function TransformRow({
  transform,
  dict,
  localeTag,
  formatTime,
  onPreview,
}: {
  transform: TransformRecord;
  dict: SidebarDict;
  localeTag: string;
  formatTime: FormatTimeFn;
  onPreview: (dataset: DatasetRef) => void;
}) {
  const dataset = transform.semanticHash
    ? {
        kind: "transformResult" as const,
        transformId: transform.transformId,
        semanticHash: transform.semanticHash,
      }
    : null;

  return (
    <button
      type="button"
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50"
      disabled={!dataset}
      onClick={() => dataset && onPreview(dataset)}
    >
      <div className="flex items-center gap-1.5">
        <Workflow className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{transform.name}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">
          {formatTime(transform.finishedAt)}
        </span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">
        {(transform.rowCount ?? 0).toLocaleString(localeTag)} {dict.rowsUnit} · {formatBytes(transform.bytes ?? 0)}
      </p>
    </button>
  );
}

export function ParquetPanel({ batches, backups, onPreview }: ParquetPanelProps) {
  const dict = useDictionary().conversation.sidebar.parquet;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  const formatTime = useFormatTime();
  const [transforms, setTransforms] = useState<TransformRecord[]>([]);

  useEffect(() => {
    let active = true;
    api
      .listTransforms()
      .then((rows) => {
        if (active) setTransforms(rows);
      })
      .catch(() => {
        if (active) setTransforms([]);
      });
    return () => {
      active = false;
    };
  }, []);

  const committed = batches.filter((batch) => batch.status === "committed");
  const completedTransforms = transforms.filter((transform) => transform.status === "succeeded");

  return (
    <div className="space-y-3">
      <section className="space-y-1">
        <h3 className="px-2 text-[11px] font-medium text-muted-foreground">
          {dict.extractionsTitle}（{committed.length}）
        </h3>
        {committed.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noExtractions}</p>
        ) : (
          <div className="space-y-0.5">
            {committed.map((batch) => (
              <BatchRow
                key={batch.extractionId}
                batch={batch}
                dict={dict}
                localeTag={localeTag}
                formatTime={formatTime}
                onPreview={onPreview}
              />
            ))}
          </div>
        )}
      </section>

      <section className="space-y-1">
        <h3 className="px-2 text-[11px] font-medium text-muted-foreground">
          {dict.transformsTitle}（{completedTransforms.length}）
        </h3>
        {completedTransforms.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noTransforms}</p>
        ) : (
          <div className="space-y-0.5">
            {completedTransforms.map((transform) => (
              <TransformRow
                key={transform.transformId}
                transform={transform}
                dict={dict}
                localeTag={localeTag}
                formatTime={formatTime}
                onPreview={onPreview}
              />
            ))}
          </div>
        )}
      </section>

      <section className="space-y-1">
        <h3 className="px-2 text-[11px] font-medium text-muted-foreground">
          {dict.backupsTitle}（{backups.length}）
        </h3>
        {backups.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noBackups}</p>
        ) : (
          <div className="space-y-0.5">
            {backups.map((backup) => (
              <BackupRow key={backup.backupId} backup={backup} formatTime={formatTime} onPreview={onPreview} />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
