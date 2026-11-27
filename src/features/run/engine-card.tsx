import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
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
  const dict = useDictionary().run.engine;
  return (
    <div className="space-y-2">
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-1">
          <h4 className="text-xs font-semibold">{dict.title}</h4>
          <p className="text-xs text-muted-foreground">{dict.description}</p>
        </div>
        <Button variant="ghost" size="sm" onClick={onRefresh} disabled={disabled}>
          {dict.refresh}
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
                    {candidate.available ? candidate.version : dict.unavailable}
                  </Badge>
                  {active && <Badge variant="success">{dict.selected}</Badge>}
                </div>
                <p className="truncate text-xs text-muted-foreground" title={candidate.detail}>
                  {candidate.detail.length > 0 ? candidate.detail : dict.noDetail}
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
                  {dict.use}
                </Button>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
