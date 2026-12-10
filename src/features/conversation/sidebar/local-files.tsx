import type { ReactNode } from "react";

import { Database, File, FolderOpen, GitCompareArrows, Upload, Workflow } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary, useFormatTime, useLocale } from "@/i18n/locale";
import type {
  DatasetRef,
  DiffRecord,
  ExtractionBatchSummary,
  GeneratedFile,
  ImportedFile,
  TransformRecord,
} from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

type SidebarDict = ReturnType<typeof useDictionary>["conversation"]["sidebar"]["dataSources"];
type FormatTimeFn = (iso: string) => string;

type PreviewDataset = (dataset: DatasetRef) => void;

export type LocalFilesProps = {
  importedFiles: ImportedFile[] | null;
  generatedFiles: GeneratedFile[];
  batches: ExtractionBatchSummary[];
  transforms: TransformRecord[];
  diffs: DiffRecord[];
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string, contentHash: string) => void;
  onPreviewDataset: PreviewDataset;
  onPreviewDiff: (diffId: string) => void;
};

function FileGroup({
  title,
  count,
  empty,
  children,
}: {
  title: string;
  count: number;
  empty: string;
  children: ReactNode;
}) {
  return (
    <section className="space-y-1">
      <h3 className="px-2 text-[11px] font-medium text-muted-foreground">
        {title}（{count}）
      </h3>
      {count === 0 ? <p className="px-2 py-1 text-[11px] text-muted-foreground">{empty}</p> : children}
    </section>
  );
}

function ImportedFileRow({
  file,
  busy,
  dict,
  formatTime,
  onPreview,
  onInsert,
}: {
  file: ImportedFile;
  busy: boolean;
  dict: SidebarDict;
  formatTime: FormatTimeFn;
  onPreview: PreviewDataset;
  onInsert: (text: string) => void;
}) {
  const dataset: DatasetRef = {
    kind: "importedFile",
    importedFileId: file.importedFileId,
    sha256: file.contentHash,
  };
  return (
    <div className="flex items-center gap-1 rounded-md hover:bg-accent">
      <button
        type="button"
        className="min-w-0 flex-1 px-2 py-1 text-left disabled:opacity-50"
        disabled={busy}
        onClick={() => onPreview(dataset)}
      >
        <span className="flex items-center gap-1.5">
          <File className="size-3 shrink-0 text-muted-foreground" />
          <span className="min-w-0 break-all font-mono text-[11px]">{file.filename}</span>
        </span>
        <span className="mt-0.5 block pl-5 text-[10px] text-muted-foreground">
          {formatBytes(file.sizeBytes)} · {formatTime(file.importedAt)} · {file.contentHash.slice(0, 12)}
        </span>
      </button>
      <Button
        size="sm"
        variant="ghost"
        className="h-6 shrink-0 px-2 text-[10px]"
        disabled={busy}
        onClick={() => onInsert(`${dict.referencePrefix} importedFile:${file.importedFileId}@${file.contentHash}`)}
      >
        {dict.reference}
      </Button>
    </div>
  );
}

function GeneratedFileRow({
  file,
  busy,
  dict,
  formatTime,
  onPreview,
  onInsert,
}: {
  file: GeneratedFile;
  busy: boolean;
  dict: SidebarDict;
  formatTime: FormatTimeFn;
  onPreview: (path: string, contentHash: string) => void;
  onInsert: (text: string) => void;
}) {
  return (
    <div className="flex items-center gap-1 rounded-md hover:bg-accent">
      <button
        type="button"
        className="min-w-0 flex-1 px-2 py-1 text-left disabled:opacity-50"
        disabled={busy}
        onClick={() => onPreview(file.logicalPath, file.currentHash)}
      >
        <span className="flex items-center gap-1.5">
          <File className="size-3 shrink-0 text-muted-foreground" />
          <span className="min-w-0 break-all font-mono text-[11px]">{file.logicalPath}</span>
        </span>
        <span className="mt-0.5 block pl-5 text-[10px] text-muted-foreground">
          {formatBytes(file.sizeBytes)} · {formatTime(file.updatedAt)} · {file.currentHash.slice(0, 12)}
        </span>
      </button>
      <Button
        size="sm"
        variant="ghost"
        className="h-6 shrink-0 px-2 text-[10px]"
        disabled={busy}
        onClick={() => onInsert(`${dict.referencePrefix} ${file.logicalPath}`)}
      >
        {dict.reference}
      </Button>
    </div>
  );
}

function ExtractionRow({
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
  onPreview: PreviewDataset;
}) {
  return (
    <button
      type="button"
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60"
      onClick={() => onPreview(batch.table)}
    >
      <div className="flex items-center gap-1.5">
        <Database className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{batch.resource}</span>
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">{formatTime(batch.startedAt)}</span>
      </div>
      <p className="mt-0.5 pl-5 text-[10px] text-muted-foreground">
        {batch.connectionId} · {batch.rowCount.toLocaleString(localeTag)} {dict.rowsSuffix} · {formatBytes(batch.bytes)}
      </p>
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
  onPreview: PreviewDataset;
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
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60 disabled:pointer-events-none disabled:opacity-50"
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
        {(transform.rowCount ?? 0).toLocaleString(localeTag)} {dict.rowsSuffix} · {formatBytes(transform.bytes ?? 0)}
      </p>
    </button>
  );
}

function DiffRow({
  diff,
  dict,
  busy,
  onPreview,
}: {
  diff: DiffRecord;
  dict: SidebarDict;
  busy: boolean;
  onPreview: () => void;
}) {
  return (
    <button
      type="button"
      className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent/60 disabled:opacity-50"
      disabled={busy}
      onClick={onPreview}
    >
      <span className="flex items-center gap-1.5">
        <GitCompareArrows className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 break-all font-mono text-[10px]">
          {refLabel(dict, diff.left)} ↔ {refLabel(dict, diff.right)}
        </span>
      </span>
      <span className="mt-0.5 block pl-5 text-[10px] text-muted-foreground">
        {diff.status === "succeeded" && diff.counts
          ? `+${diff.counts.added} −${diff.counts.removed} ~${diff.counts.changed}`
          : (diff.errorCode ?? diff.status)}
      </span>
    </button>
  );
}

export function LocalFiles({
  importedFiles,
  generatedFiles,
  batches,
  transforms,
  diffs,
  busy,
  onImport,
  onInsert,
  onPreview,
  onPreviewDataset,
  onPreviewDiff,
}: LocalFilesProps) {
  const dict = useDictionary().conversation.sidebar.dataSources;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  const formatTime = useFormatTime();
  const imports = importedFiles ?? [];
  const committed = batches.filter((batch) => batch.status === "committed");
  const completedTransforms = transforms.filter((transform) => transform.status === "succeeded");
  const importedCount = imports.length + committed.length;
  const generatedCount = generatedFiles.length + completedTransforms.length;

  return (
    <section className="space-y-3">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 text-xs font-medium">
          <FolderOpen className="size-3.5" />
          {dict.localFiles}
          <Badge variant="outline" className="h-5 px-1 text-[10px]">
            {importedCount + generatedCount + diffs.length}
          </Badge>
        </div>
        <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onImport}>
          <Upload className="size-3" />
          {dict.import}
        </Button>
      </div>

      <FileGroup
        title={dict.importedFilesTitle}
        count={importedCount}
        empty={importedFiles === null ? dict.readingFiles : dict.noFiles}
      >
        <div className="space-y-0.5">
          {imports.map((file) => (
            <ImportedFileRow
              key={file.importedFileId}
              file={file}
              busy={busy}
              dict={dict}
              formatTime={formatTime}
              onPreview={onPreviewDataset}
              onInsert={onInsert}
            />
          ))}
          {committed.map((batch) => (
            <ExtractionRow
              key={batch.extractionId}
              batch={batch}
              dict={dict}
              localeTag={localeTag}
              formatTime={formatTime}
              onPreview={onPreviewDataset}
            />
          ))}
        </div>
      </FileGroup>

      <FileGroup title={dict.generatedFilesTitle} count={generatedCount} empty={dict.noGeneratedFiles}>
        <div className="space-y-0.5">
          {generatedFiles.map((file) => (
            <GeneratedFileRow
              key={file.logicalPath}
              file={file}
              busy={busy}
              dict={dict}
              formatTime={formatTime}
              onPreview={onPreview}
              onInsert={onInsert}
            />
          ))}
          {completedTransforms.map((transform) => (
            <TransformRow
              key={transform.transformId}
              transform={transform}
              dict={dict}
              localeTag={localeTag}
              formatTime={formatTime}
              onPreview={onPreviewDataset}
            />
          ))}
        </div>
      </FileGroup>

      <FileGroup title={dict.diffResultsTitle} count={diffs.length} empty={dict.noDiffResults}>
        <div className="space-y-0.5">
          {diffs.map((diff) => (
            <DiffRow
              key={diff.diffId}
              diff={diff}
              dict={dict}
              busy={busy}
              onPreview={() => onPreviewDiff(diff.diffId)}
            />
          ))}
        </div>
      </FileGroup>
    </section>
  );
}

function refLabel(dict: SidebarDict, ref: DatasetRef) {
  switch (ref.kind) {
    case "transformResult":
      return dict.refTransform.replace("{id}", ref.transformId.slice(-6));
    case "backup":
      return dict.refBackup.replace("{id}", ref.backupId.slice(-6));
    case "extractionBatch":
      return dict.refBatch.replace("{id}", ref.extractionId.slice(-6));
    case "importedFile":
      return dict.refImported.replace("{id}", ref.importedFileId.slice(-6));
    case "projectFile":
      return ref.path.split("/").pop() ?? ref.path;
  }
}
