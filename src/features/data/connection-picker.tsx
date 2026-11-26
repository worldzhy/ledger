import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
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
  return (
    <Card>
      <CardHeader>
        <CardTitle>连接</CardTitle>
        <CardDescription>工作台直接以本机凭证访问连接；每次抽取与对比都会写入工作区的批次记录。</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-wrap items-center gap-2">
        {connections.length === 0 ? (
          <p className="text-sm text-muted-foreground">还没有配置数据连接，请先在设置里添加。</p>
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
          刷新
        </Button>
        {selectedId && <span className="font-mono text-xs text-muted-foreground">{selectedId}</span>}
      </CardContent>
    </Card>
  );
}
