import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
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
  return (
    <Card>
      <CardHeader className="flex-row items-start justify-between gap-3">
        <div className="space-y-1">
          <CardTitle>目录</CardTitle>
          <CardDescription>
            {catalog
              ? `发现于 ${formatTime(catalog.discoveredAt)} · ${catalog.resources.length} 个资源`
              : "尚未读取目录。"}
          </CardDescription>
        </div>
        <Button size="sm" variant="outline" disabled={locked || disabled} onClick={onDiscover}>
          发现资源
        </Button>
      </CardHeader>
      <CardContent className="space-y-2">
        {!catalog ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            点击「发现资源」读取连接暴露的表与对象。
          </p>
        ) : catalog.resources.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">连接没有返回任何资源。</p>
        ) : (
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="bg-muted text-muted-foreground">
                <tr>
                  <th className="px-3 py-2 font-medium">资源</th>
                  <th className="px-3 py-2 font-medium">类型</th>
                  <th className="px-3 py-2 font-medium">写模式</th>
                  <th className="px-3 py-2 font-medium">主键</th>
                </tr>
              </thead>
              <tbody>
                {catalog.resources.map((resource) => {
                  const current = resource.resource === selectedResource;
                  return (
                    <tr key={resource.resource} className={current ? "border-t bg-secondary/60" : "border-t"}>
                      <td className="px-3 py-2">
                        <button
                          type="button"
                          className="break-all text-left font-mono hover:underline disabled:no-underline"
                          disabled={locked}
                          onClick={() => onSelect(current ? null : resource.resource)}
                        >
                          {resource.resource}
                        </button>
                      </td>
                      <td className="px-3 py-2">{resourceKindLabel(resource.kind)}</td>
                      <td className="px-3 py-2">{writeModeLabel(resource.writeMode)}</td>
                      <td className="px-3 py-2 font-mono">
                        {resource.primaryKey.length > 0 ? resource.primaryKey.join(", ") : "—"}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
