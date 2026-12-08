import { Database, FileCode, Link2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { useDictionary } from "@/i18n/locale";
import type { DagResourcesDto, DagScriptDto } from "@/lib/bindings";
import type { DatasetRef } from "@/lib/generated";

export function DagResources({
  resources,
  selectedNodeId,
  onOpenScript,
  onPreviewDataset,
}: {
  resources: DagResourcesDto;
  selectedNodeId: string | null;
  onOpenScript: (script: DagScriptDto) => void;
  onPreviewDataset: (dataset: DatasetRef) => void;
}) {
  const dict = useDictionary().inspector;
  const datasets = selectedNodeId
    ? resources.datasets.filter((resource) => resource.nodeId === selectedNodeId)
    : resources.datasets;
  const scripts = selectedNodeId
    ? resources.scripts.filter((resource) => resource.nodeId === selectedNodeId)
    : resources.scripts;
  const connections = selectedNodeId
    ? resources.connections.filter((resource) => resource.nodeId === selectedNodeId)
    : resources.connections;
  const total = resources.datasets.length + resources.scripts.length + resources.connections.length;
  const visible = datasets.length + scripts.length + connections.length;

  return (
    <section className="space-y-2 border-t border-border/60 pt-2" aria-label={dict.dagResourcesTitle}>
      <h3 className="px-1 text-[11px] font-medium text-muted-foreground">{dict.dagResourcesTitle}</h3>
      {total === 0 || visible === 0 ? (
        <p className="px-1 py-1 text-[11px] text-muted-foreground">
          {total === 0 ? dict.dagResourcesEmpty : dict.dagResourcesFilteredEmpty}
        </p>
      ) : (
        <div className="space-y-2">
          <ResourceGroup title={dict.dagDatasetsTitle} icon={<Database className="size-3.5" />}>
            {datasets.map((dataset, index) => {
              const role = dataset.role === "input" ? dict.dagRoleInput : dict.dagRoleOutput;
              return (
                <button
                  key={`${dataset.nodeId}:${dataset.role}:${dataset.name}:${index}`}
                  type="button"
                  className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:cursor-default disabled:opacity-60"
                  disabled={!dataset.datasetRef}
                  onClick={() => dataset.datasetRef && onPreviewDataset(dataset.datasetRef)}
                >
                  <span className="flex items-center gap-1.5">
                    <span className="min-w-0 flex-1 truncate text-[11px] font-medium" title={dataset.name}>
                      {dataset.name}
                    </span>
                    <Badge variant="outline" className="shrink-0 px-1 py-0 text-[9px]">
                      {role}
                    </Badge>
                  </span>
                  <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground">
                    {dataset.nodeId}
                    {!dataset.datasetRef ? ` · ${dict.dagDatasetPending}` : ""}
                  </span>
                </button>
              );
            })}
          </ResourceGroup>

          <ResourceGroup title={dict.dagScriptsTitle} icon={<FileCode className="size-3.5" />}>
            {scripts.map((script) => (
              <button
                key={script.nodeId}
                type="button"
                className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => onOpenScript(script)}
              >
                <span className="flex items-center gap-1.5">
                  <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{script.name}</span>
                  <Badge variant="outline" className="shrink-0 px-1 py-0 text-[9px] uppercase">
                    {script.language}
                  </Badge>
                </span>
                <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground">
                  {script.path ?? script.nodeId}
                </span>
              </button>
            ))}
          </ResourceGroup>

          <ResourceGroup title={dict.dagConnectionsTitle} icon={<Link2 className="size-3.5" />}>
            {connections.map((connection) => (
              <div key={`${connection.nodeId}:${connection.role}`} className="rounded-md px-2 py-1.5">
                <div className="flex items-center gap-1.5">
                  <span className="min-w-0 flex-1 truncate text-[11px] font-medium" title={connection.resource}>
                    {connection.resource}
                  </span>
                  <Badge variant="outline" className="shrink-0 px-1 py-0 text-[9px]">
                    {connection.role === "source" ? dict.dagRoleSource : dict.dagRoleTarget}
                  </Badge>
                </div>
                <p className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                  {connection.connectionId} · {connection.nodeId}
                </p>
              </div>
            ))}
          </ResourceGroup>
        </div>
      )}
    </section>
  );
}

function ResourceGroup({ title, icon, children }: { title: string; icon: React.ReactNode; children: React.ReactNode }) {
  if (!children || (Array.isArray(children) && children.length === 0)) {
    return null;
  }
  return (
    <section className="space-y-0.5">
      <h4 className="flex items-center gap-1.5 px-1 text-[10px] font-medium text-muted-foreground">
        {icon}
        {title}
      </h4>
      <div className="space-y-0.5">{children}</div>
    </section>
  );
}
