import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useDictionary } from "@/i18n/locale";
import type { Catalog } from "@/lib/generated";
import { formatTime, resourceKindLabel, writeModeLabel } from "@/lib/labels";

type Props = {
  catalog: Catalog | null;
  selectedResource: string | null;
  locked: boolean;
  disabled: boolean;
  onSelect: (resource: string | null) => void;
  onDiscover: () => void;
};

export function CatalogPanel({ catalog, selectedResource, locked, disabled, onSelect, onDiscover }: Props) {
  const copy = useDictionary().data.catalog;
  return (
    <Card className="h-fit">
      <CardHeader className="space-y-2">
        <div className="flex items-center justify-between gap-2">
          <CardTitle className="text-sm">{copy.title}</CardTitle>
          <Button size="sm" variant="outline" disabled={locked || disabled} onClick={onDiscover}>
            {copy.discover}
          </Button>
        </div>
        <CardDescription>
          {catalog
            ? `${formatTime(catalog.discoveredAt)} ${copy.discoveredAt} · ${catalog.resources.length} ${copy.resourcesUnit}`
            : copy.notLoaded}
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-1">
        {!catalog ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{copy.clickToDiscover}</p>
        ) : catalog.resources.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{copy.noResources}</p>
        ) : (
          catalog.resources.map((resource) => {
            const current = resource.resource === selectedResource;
            return (
              <button
                key={resource.resource}
                type="button"
                className={
                  current
                    ? "w-full rounded-md bg-accent px-2 py-2 text-left"
                    : "w-full rounded-md px-2 py-2 text-left hover:bg-accent"
                }
                disabled={locked}
                onClick={() => onSelect(current ? null : resource.resource)}
              >
                <span className="block break-all font-mono text-xs">{resource.resource}</span>
                <span className="mt-0.5 block text-[11px] text-muted-foreground">
                  {resourceKindLabel(resource.kind)} · {writeModeLabel(resource.writeMode)}
                  {resource.primaryKey.length > 0 ? ` · ${copy.primaryKey} ${resource.primaryKey.join(", ")}` : ""}
                </span>
              </button>
            );
          })
        )}
      </CardContent>
    </Card>
  );
}
