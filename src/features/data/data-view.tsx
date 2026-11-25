import { Loader2 } from "lucide-react";

import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { TraceCard } from "@/features/run/trace-card";
import { ViewShell } from "@/features/shell/view-shell";

import { BatchPanel } from "./batch-panel";
import { CatalogPanel } from "./catalog-panel";
import { ConnectionPicker } from "./connection-picker";
import { DiffPanel } from "./diff-panel";
import { QueryPanel } from "./query-panel";
import { useDataWorkbench } from "./use-data-workbench";

export function DataView({
  disabled,
  workspace,
  traceKey,
}: {
  disabled: boolean;
  workspace: string | null;
  traceKey: string | null;
}) {
  const workbench = useDataWorkbench();
  const locked = disabled || workbench.busy !== null;

  return (
    <ViewShell
      side={
        workbench.loaded ? (
          <>
            <ConnectionPicker
              connections={workbench.connections}
              selectedId={workbench.selectedConnectionId}
              locked={locked}
              onSelect={workbench.selectConnection}
              onRefresh={() => void workbench.refreshConnections()}
            />
            <CatalogPanel
              catalog={workbench.catalog}
              selectedResource={workbench.selectedResource}
              locked={locked}
              disabled={disabled}
              onSelect={(resource) => void workbench.selectResource(resource)}
              onDiscover={() => void workbench.discover()}
            />
          </>
        ) : undefined
      }
      main={
        <div className="space-y-4">
          {workbench.error && (
            <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
              {workbench.error}
              {workbench.error.includes("READ_BUSY") && (
                <p className="mt-1 text-xs">该批次仍被对比记录引用，请先删除相关对比。</p>
              )}
            </div>
          )}

          {workbench.busy && (
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <Loader2 className="size-3.5 animate-spin" />
              {workbench.busy}
            </div>
          )}

          {!workbench.loaded ? (
            <p className="text-sm text-muted-foreground">正在读取连接…</p>
          ) : (
            <>
              <BatchPanel
                batches={workbench.batches}
                selectedResource={workbench.selectedResource}
                locked={locked}
                disabled={disabled}
                onExtract={() => void workbench.extract()}
                onPreview={(batch) => void workbench.previewTable(batch)}
                onDelete={(batch) => void workbench.deleteBatch(batch)}
              />
              <QueryPanel
                batches={workbench.batches}
                attempt={workbench.queryAttempt}
                locked={locked}
                disabled={disabled}
                onRun={(sql, inputs) => void workbench.runQuery(sql, inputs)}
              />
              <DiffPanel
                batches={workbench.batches}
                diffs={workbench.diffs}
                query={workbench.queryAttempt?.record ?? null}
                locked={locked}
                disabled={disabled}
                onRun={(left, right, keyColumns) => void workbench.runDiff(left, right, keyColumns)}
                onPreview={(diffId) => void workbench.previewDiff(diffId)}
                onDelete={(diffId) => void workbench.deleteDiff(diffId)}
              />
            </>
          )}

          <TraceCard workspace={workspace} refreshKey={traceKey} />
        </div>
      }
      inspector={
        workbench.preview ? (
          <ArtifactPreviewPanel preview={workbench.preview.value} onClose={workbench.closePreview} />
        ) : undefined
      }
    />
  );
}
