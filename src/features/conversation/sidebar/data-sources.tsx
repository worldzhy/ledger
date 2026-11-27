import { useState, type ReactNode } from "react";

import { Archive, CheckCircle2, ChevronRight, Database, FolderOpen, Globe, Plus } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useFormatTime } from "@/i18n/locale";
import type { Connection, DiffRecord, ExtractionBatchSummary, WorkspaceDataFile } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

export type CatalogMap = Record<
  string,
  {
    catalog: { resources: { resource: string; rowEstimate?: number }[] } | null;
    batches: ExtractionBatchSummary[];
    loading: boolean;
    loaded: boolean;
    error: string | null;
  }
>;
export type TestMap = Record<string, { ok: boolean; detail: string } | undefined>;

export type DataSourcesProps = {
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  connections: Connection[];
  catalogs: CatalogMap;
  batches: ExtractionBatchSummary[];
  testResults: TestMap;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string) => void;
  onPreviewDiff: (diffId: string) => void;
  onDiscoverOne: (connectionId: string) => void;
  onTestConnection: (connectionId: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
  onOpenSettings: () => void;
};

export function DataSources({
  dataFiles,
  diffs,
  connections,
  catalogs,
  batches,
  testResults,
  busy,
  onImport,
  onInsert,
  onPreview,
  onPreviewDiff,
  onDiscoverOne,
  onTestConnection,
  onExtractOne,
  onPreviewBatch,
  onOpenSettings,
}: DataSourcesProps) {
  const formatTime = useFormatTime();
  const databaseConns = connections.filter(
    (c) => c.kind === "postgres" || c.kind === "sqlite" || c.kind === "snowflake",
  );
  const storageConns = connections.filter((c) => c.kind === "s3");
  const apiConns = connections.filter((c) => c.kind === "http");

  return (
    <div className="space-y-4">
      <section className="space-y-1.5">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-xs font-medium">
            <FolderOpen className="size-3.5" />
            本地文件
            {dataFiles && dataFiles.length > 0 && (
              <Badge variant="outline" className="h-5 px-1 text-[10px]">
                {dataFiles.length}
              </Badge>
            )}
          </div>
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onImport}>
            <Plus className="size-3" />
            导入
          </Button>
        </div>
        {dataFiles === null ? (
          <p className="text-[11px] text-muted-foreground">正在读取文件…</p>
        ) : dataFiles.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">
            还没有 CSV / Excel / JSON / Parquet 等数据文件。点"导入"从本地选择。
          </p>
        ) : (
          <div className="space-y-0.5">
            {dataFiles.slice(0, 6).map((file) => (
              <div key={file.path} className="flex items-center gap-1 rounded-md hover:bg-accent">
                <button
                  type="button"
                  className="min-w-0 flex-1 px-2 py-1 text-left disabled:opacity-50"
                  disabled={busy}
                  onClick={() => onPreview(file.path)}
                >
                  <span className="block break-all font-mono text-[11px]">{file.path}</span>
                  <span className="block text-[10px] text-muted-foreground">
                    {formatBytes(file.bytes)} · {formatTime(file.modifiedAt)}
                  </span>
                </button>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 shrink-0 px-2 text-[10px]"
                  disabled={busy}
                  onClick={() => onInsert(`[引用] ${file.path}`)}
                >
                  引用
                </Button>
              </div>
            ))}
          </div>
        )}
      </section>

      <ConnectionsGroup
        title="数据库"
        icon={<Database className="size-3.5" />}
        connections={databaseConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        action={
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onOpenSettings}>
            <Plus className="size-3" />
            连接
          </Button>
        }
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      <ConnectionsGroup
        title="对象存储"
        icon={<Archive className="size-3.5" />}
        connections={storageConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      <ConnectionsGroup
        title="API"
        icon={<Globe className="size-3.5" />}
        connections={apiConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      {connections.length === 0 && (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">
          还没有数据连接。在项目设置（左栏顶部齿轮图标）里添加 PostgreSQL / Snowflake / S3 / HTTP / SQLite
          连接，保存后自动出现在这里。
        </p>
      )}

      {batches.length > 0 && (
        <section className="space-y-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">已抽取批次（{batches.length}）</h3>
          <div className="space-y-0.5">
            {batches.slice(0, 8).map((batch) => (
              <button
                key={batch.extractionId}
                type="button"
                className="flex w-full items-center gap-1 rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy || batch.status !== "committed"}
                onClick={() => onPreviewBatch(batch)}
              >
                <CheckCircle2 className="size-3 shrink-0 text-success" />
                <span className="min-w-0 flex-1 truncate font-mono text-[11px]">{batch.resource}</span>
                <span className="shrink-0 text-[10px] text-muted-foreground">
                  {batch.rowCount.toLocaleString("zh-CN")} 行
                </span>
              </button>
            ))}
          </div>
        </section>
      )}

      {diffs.length > 0 && (
        <section className="space-y-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">对比结果（{diffs.length}）</h3>
          <div className="space-y-0.5">
            {diffs.slice(0, 3).map((diff) => (
              <button
                key={diff.diffId}
                type="button"
                className="w-full rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy}
                onClick={() => onPreviewDiff(diff.diffId)}
              >
                <span className="block break-all font-mono text-[10px]">
                  {refLabel(diff.left)} ↔ {refLabel(diff.right)}
                </span>
                <span className="block text-[10px] text-muted-foreground">
                  {diff.status === "succeeded" && diff.counts
                    ? `+${diff.counts.added} −${diff.counts.removed} ~${diff.counts.changed}`
                    : (diff.errorCode ?? diff.status)}
                </span>
              </button>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

function ConnectionsGroup({
  title,
  icon,
  connections,
  catalogs,
  testResults,
  busy,
  action,
  onDiscoverOne,
  onTestConnection,
  onExtractOne,
  onPreviewBatch,
}: {
  title: string;
  icon: ReactNode;
  connections: Connection[];
  catalogs: CatalogMap;
  testResults: TestMap;
  busy: boolean;
  action?: ReactNode;
  onDiscoverOne: (id: string) => void;
  onTestConnection: (id: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
}) {
  if (connections.length === 0 && !action) return null;
  return (
    <section className="space-y-1">
      <div className="flex items-center gap-1.5 text-xs font-medium">
        {icon}
        {title}
        <Badge variant="outline" className="h-5 px-1 text-[10px]">
          {connections.length}
        </Badge>
        <div className="ml-auto">{action}</div>
      </div>
      <div className="space-y-0.5">
        {connections.map((conn) => (
          <ConnectionRow
            key={conn.connectionId}
            connection={conn}
            catalogEntry={catalogs[conn.connectionId]}
            testResult={testResults[conn.connectionId]}
            busy={busy}
            onDiscover={() => onDiscoverOne(conn.connectionId)}
            onTest={() => onTestConnection(conn.connectionId)}
            onExtract={(resource) => onExtractOne(conn.connectionId, resource)}
            onPreviewBatch={onPreviewBatch}
          />
        ))}
      </div>
    </section>
  );
}

function ConnectionRow({
  connection,
  catalogEntry,
  testResult,
  busy,
  onDiscover,
  onTest,
  onExtract,
  onPreviewBatch,
}: {
  connection: Connection;
  catalogEntry: CatalogMap[string] | undefined;
  testResult: { ok: boolean; detail: string } | undefined;
  busy: boolean;
  onDiscover: () => void;
  onTest: () => void;
  onExtract: (resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
}) {
  const [open, setOpen] = useState(false);

  const statusBadge = () => {
    if (testResult?.ok)
      return (
        <Badge variant="outline" className="h-5 border-success/60 bg-success/5 text-[10px] text-success">
          ✅
        </Badge>
      );
    if (testResult && !testResult.ok)
      return (
        <Badge variant="outline" className="h-5 border-destructive/60 bg-destructive/5 text-[10px] text-destructive">
          ⚠️
        </Badge>
      );
    return (
      <Badge variant="outline" className="h-5 text-[10px] text-muted-foreground">
        未测试
      </Badge>
    );
  };

  return (
    <div>
      <button
        type="button"
        className="flex w-full items-center gap-1 px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
        disabled={busy}
        onClick={() => setOpen((current) => !current)}
      >
        <ChevronRight className={`size-3 shrink-0 transition-transform ${open ? "rotate-90" : ""}`} />
        <span className="min-w-0 flex-1 truncate text-[11px]">
          {connection.label || connection.connectionId}
          <span className="ml-1 font-mono text-[10px] text-muted-foreground">{connection.kind}</span>
        </span>
        {statusBadge()}
      </button>
      {open && (
        <div className="space-y-1 px-2 py-1.5">
          {!catalogEntry && (
            <div className="flex gap-1">
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onDiscover}>
                发现表
              </Button>
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                测试连接
              </Button>
            </div>
          )}
          {catalogEntry?.loading && <p className="text-[11px] text-muted-foreground">正在发现资源…</p>}
          {catalogEntry?.error && <ErrorNotice variant="compact" message={catalogEntry.error} />}
          {catalogEntry?.catalog?.resources && catalogEntry.catalog.resources.length > 0 ? (
            <>
              <div className="space-y-0.5">
                {catalogEntry.catalog.resources.map((resource) => {
                  const existingBatch = catalogEntry.batches.find((b) => b.resource === resource.resource);
                  return (
                    <div key={resource.resource} className="flex items-center gap-1">
                      <span className="min-w-0 flex-1 truncate font-mono text-[10px]">{resource.resource}</span>
                      {existingBatch ? (
                        <button
                          type="button"
                          className="shrink-0 text-[10px] text-muted-foreground hover:text-foreground"
                          disabled={busy || existingBatch.status !== "committed"}
                          onClick={() => onPreviewBatch(existingBatch)}
                        >
                          已抽 {existingBatch.rowCount}行
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="shrink-0 text-[10px] text-primary hover:underline"
                          disabled={busy}
                          onClick={() => onExtract(resource.resource)}
                        >
                          抽取
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
              <div className="flex gap-1 pt-1">
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onDiscover}>
                  刷新
                </Button>
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                  测试
                </Button>
              </div>
            </>
          ) : null}
        </div>
      )}
    </div>
  );
}

function refLabel(ref: {
  path?: string;
  connectionId?: string;
  resource?: string;
  extractionId?: string;
  queryId?: string;
}) {
  if (ref.queryId) return `查询 ${ref.queryId.slice(-6)}`;
  if (ref.extractionId) return `批次 ${ref.extractionId.slice(-6)}`;
  if (ref.path) return ref.path.split("/").pop() ?? ref.path;
  if (ref.resource) return ref.resource;
  return "(无)";
}
