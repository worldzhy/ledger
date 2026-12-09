import { Archive, Database, Workflow } from "lucide-react";
import { useEffect, useState } from "react";

import { useDictionary, useFormatTime, useLocale } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { BackupRowDto, ExtractionBatchSummary, TransformRecord } from "@/lib/bindings";
import { formatBytes } from "@/lib/labels";

export type ParquetPanelProps = {
  batches: ExtractionBatchSummary[];
  backups: BackupRowDto[];
};

type SidebarDict = ReturnType<typeof useDictionary>["conversation"]["sidebar"]["parquet"];

type FormatTimeFn = (iso: string) => string;

function BatchRow({
  batch,
  dict,
  localeTag,
  formatTime,
}: {
  batch: ExtractionBatchSummary;
  dict: SidebarDict;
  localeTag: string;
  formatTime: FormatTimeFn;
}) {
  return (
    <div className="rounded-md px-2 py-1.5">
      <div className="flex items-center gap-1.5">
        <Database className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{batch.resource}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">{formatTime(batch.startedAt)}</span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">
        {batch.connectionId} · {batch.rowCount.toLocaleString(localeTag)} {dict.rowsUnit} · {formatBytes(batch.bytes)}
      </p>
    </div>
  );
}

function BackupRow({ backup, formatTime }: { backup: BackupRowDto; formatTime: FormatTimeFn }) {
  return (
    <div className="rounded-md px-2 py-1.5">
      <div className="flex items-center gap-1.5">
        <Archive className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{backup.targetTable}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">{formatTime(backup.finishedAt)}</span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">{backup.connectionId ?? "—"}</p>
    </div>
  );
}

function TransformRow({
  transform,
  dict,
  localeTag,
  formatTime,
}: {
  transform: TransformRecord;
  dict: SidebarDict;
  localeTag: string;
  formatTime: FormatTimeFn;
}) {
  return (
    <div className="rounded-md px-2 py-1.5">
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
    </div>
  );
}

export function ParquetPanel({ batches, backups }: ParquetPanelProps) {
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
              <BackupRow key={backup.backupId} backup={backup} formatTime={formatTime} />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
