import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import type { EngineCandidate, EngineKind } from "@/lib/generated";
import { engineLabel } from "@/lib/labels";

export function EngineCard({
  engines,
  selected,
  disabled,
  onSelect,
  onRefresh,
}: {
  engines: EngineCandidate[];
  selected: EngineKind | null;
  disabled: boolean;
  onSelect: (kind: EngineKind) => void;
  onRefresh: () => void;
}) {
  return (
    <Card>
      <CardHeader>
        <div className="flex items-start justify-between gap-3">
          <div className="space-y-1">
            <CardTitle>容器引擎</CardTitle>
            <CardDescription>
              复用本机已安装的 Podman 或 Docker Desktop。
            </CardDescription>
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={onRefresh}
            disabled={disabled}
          >
            重新探测
          </Button>
        </div>
      </CardHeader>
      <CardContent className="space-y-2">
        {engines.map((candidate) => {
          const active = selected === candidate.kind;
          return (
            <div
              key={candidate.kind}
              className="flex items-center justify-between gap-3 rounded-md border px-3 py-2"
            >
              <div className="min-w-0 space-y-0.5">
                <div className="flex items-center gap-2 text-sm font-medium">
                  {engineLabel(candidate.kind)}
                  <Badge
                    variant={candidate.available ? "secondary" : "outline"}
                  >
                    {candidate.available ? candidate.version : "不可用"}
                  </Badge>
                  {active && <Badge variant="success">已选</Badge>}
                </div>
                <p className="break-words text-xs text-muted-foreground">
                  {candidate.detail.length > 0
                    ? candidate.detail
                    : "未提供更多信息"}
                </p>
              </div>
              <Button
                size="sm"
                variant={active ? "secondary" : "outline"}
                disabled={disabled || !candidate.available || active}
                onClick={() => onSelect(candidate.kind)}
              >
                {active ? "当前" : "使用"}
              </Button>
            </div>
          );
        })}
      </CardContent>
    </Card>
  );
}
