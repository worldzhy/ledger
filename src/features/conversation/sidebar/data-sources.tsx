import { useState, type ReactNode } from "react";

import { Archive, ChevronRight, Database, Globe, Plus } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import type {
  Connection,
  DatasetRef,
  DiffRecord,
  ExtractionBatchSummary,
  GeneratedFile,
  ImportedFile,
  TransformRecord,
} from "@/lib/generated";

import { LocalFiles } from "./local-files";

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

type SidebarDict = ReturnType<typeof useDictionary>["conversation"]["sidebar"]["dataSources"];

export type DataSourcesProps = {
  importedFiles: ImportedFile[] | null;
  generatedFiles: GeneratedFile[];
  diffs: DiffRecord[];
  connections: Connection[];
  catalogs: CatalogMap;
  batches: ExtractionBatchSummary[];
  transforms: TransformRecord[];
  testResults: TestMap;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string, contentHash: string) => void;
  onPreviewDiff: (diffId: string) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
  onDiscoverOne: (connectionId: string) => void;
  onTestConnection: (connectionId: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
  onOpenSettings: () => void;
};

export function DataSources({
  importedFiles,
  generatedFiles,
  diffs,
  connections,
  catalogs,
  batches,
  transforms,
  testResults,
  busy,
  onImport,
  onInsert,
  onPreview,
  onPreviewDiff,
  onPreviewDataset,
  onDiscoverOne,
  onTestConnection,
  onExtractOne,
  onPreviewBatch,
  onOpenSettings,
}: DataSourcesProps) {
  const dict = useDictionary().conversation.sidebar.dataSources;
  const databaseConns = connections.filter(
    (c) => c.kind === "postgres" || c.kind === "sqlite" || c.kind === "snowflake",
  );
  const storageConns = connections.filter((c) => c.kind === "s3");
  const apiConns = connections.filter((c) => c.kind === "http");

  return (
    <div className="space-y-4">
      <LocalFiles
        importedFiles={importedFiles}
        generatedFiles={generatedFiles}
        batches={batches}
        transforms={transforms}
        diffs={diffs}
        busy={busy}
        onImport={onImport}
        onInsert={onInsert}
        onPreview={onPreview}
        onPreviewDataset={onPreviewDataset}
        onPreviewDiff={onPreviewDiff}
      />

      <ConnectionsGroup
        dict={dict}
        title={dict.groupDatabase}
        icon={<Database className="size-3.5" />}
        connections={databaseConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        action={
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onOpenSettings}>
            <Plus className="size-3" />
            {dict.connect}
          </Button>
        }
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      <ConnectionsGroup
        dict={dict}
        title={dict.groupStorage}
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
        dict={dict}
        title={dict.groupApi}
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

      {connections.length === 0 && <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noConnections}</p>}
    </div>
  );
}

function ConnectionsGroup({
  dict,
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
  dict: SidebarDict;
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
            dict={dict}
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
  dict,
  connection,
  catalogEntry,
  testResult,
  busy,
  onDiscover,
  onTest,
  onExtract,
  onPreviewBatch,
}: {
  dict: SidebarDict;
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
        {dict.statusUntested}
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
                {dict.discoverTables}
              </Button>
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                {dict.testConnection}
              </Button>
            </div>
          )}
          {catalogEntry?.loading && <p className="text-[11px] text-muted-foreground">{dict.discovering}</p>}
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
                          {dict.extracted.replace("{count}", String(existingBatch.rowCount))}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="shrink-0 text-[10px] text-primary hover:underline"
                          disabled={busy}
                          onClick={() => onExtract(resource.resource)}
                        >
                          {dict.extract}
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
              <div className="flex gap-1 pt-1">
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onDiscover}>
                  {dict.refresh}
                </Button>
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                  {dict.test}
                </Button>
              </div>
            </>
          ) : null}
        </div>
      )}
    </div>
  );
}
