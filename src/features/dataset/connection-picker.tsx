import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useDictionary } from "@/i18n/locale";
import type { Connection } from "@/lib/generated";
import { connectionKindLabel } from "@/lib/labels";

type Props = {
  connections: Connection[];
  selectedId: string | null;
  locked: boolean;
  onSelect: (connectionId: string) => void;
  onRefresh: () => void;
};

export function ConnectionPicker({ connections, selectedId, locked, onSelect, onRefresh }: Props) {
  const dict = useDictionary().dataset.connectionPicker;
  return (
    <Card>
      <CardHeader>
        <CardTitle>{dict.title}</CardTitle>
        <CardDescription>{dict.description}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-wrap items-center gap-2">
        {connections.length === 0 ? (
          <p className="text-sm text-muted-foreground">{dict.empty}</p>
        ) : (
          <select
            className="h-9 rounded-md border border-input bg-transparent px-3 text-sm"
            value={selectedId ?? ""}
            disabled={locked}
            onChange={(event) => onSelect(event.target.value)}
          >
            {connections.map((connection) => (
              <option key={connection.connectionId} value={connection.connectionId}>
                {connection.label || connection.connectionId} · {connectionKindLabel(connection.kind)}
              </option>
            ))}
          </select>
        )}
        <Button size="sm" variant="outline" disabled={locked} onClick={onRefresh}>
          {dict.refresh}
        </Button>
        {selectedId && <span className="font-mono text-xs text-muted-foreground">{selectedId}</span>}
      </CardContent>
    </Card>
  );
}
