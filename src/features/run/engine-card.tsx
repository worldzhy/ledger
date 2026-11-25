import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { EngineCandidate, EngineKind } from "@/lib/generated";
import { engineLabel } from "@/lib/labels";
import { cn } from "@/lib/utils";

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
    <div className="space-y-2">
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-1">
          <h4 className="text-xs font-semibold">容器引擎</h4>
          <p className="text-xs text-muted-foreground">复用本机已安装的 Podman 或 Docker Desktop。</p>
        </div>
        <Button variant="ghost" size="sm" onClick={onRefresh} disabled={disabled}>
          重新探测
        </Button>
      </div>
      <div className="grid gap-2 sm:grid-cols-2">
        {engines.map((candidate) => {
          const active = selected === candidate.kind;
          return (
            <div
              key={candidate.kind}
              className={cn(
                "flex items-center gap-2 rounded-md bg-muted/40 px-3 py-2",
                active && "ring-1 ring-primary/40",
              )}
            >
              <div className="min-w-0 flex-1 space-y-0.5">
                <div className="flex items-center gap-2 text-sm font-medium">
                  {engineLabel(candidate.kind)}
                  <Badge variant={candidate.available ? "secondary" : "outline"}>
                    {candidate.available ? candidate.version : "不可用"}
                  </Badge>
                  {active && <Badge variant="success">已选</Badge>}
                </div>
                <p className="truncate text-xs text-muted-foreground" title={candidate.detail}>
                  {candidate.detail.length > 0 ? candidate.detail : "未提供更多信息"}
                </p>
              </div>
              {candidate.available && !active && (
                <Button
                  size="sm"
                  variant="outline"
                  className="shrink-0"
                  disabled={disabled}
                  onClick={() => onSelect(candidate.kind)}
                >
                  使用
                </Button>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
