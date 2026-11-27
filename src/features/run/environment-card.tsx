import { useState } from "react";
import { CheckCircle2, Loader2, XCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import type { AppSnapshot } from "@/lib/generated";
import { formatTime, stepLabel } from "@/lib/labels";

export function EnvironmentCard({
  snapshot,
  disabled,
  onPrepare,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onPrepare: () => Promise<string | null>;
}) {
  const copy = useDictionary().run.environment;
  const report = snapshot.selfCheck;
  const [preparing, setPreparing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function prepare() {
    setPreparing(true);
    setError(null);
    try {
      const message = await onPrepare();
      if (message) {
        setError(message);
      }
    } finally {
      setPreparing(false);
    }
  }

  const status = report
    ? report.passed
      ? { label: copy.statusPassed, variant: "success" as const }
      : { label: copy.statusFailed, variant: "destructive" as const }
    : snapshot.imageReady
      ? { label: copy.statusNotSelfChecked, variant: "outline" as const }
      : { label: copy.statusNotBuilt, variant: "outline" as const };
  const action = !snapshot.imageReady ? copy.actionBuildAndCheck : report ? copy.actionRecheck : copy.actionRunCheck;

  return (
    <div className="space-y-2">
      <div className="space-y-1">
        <h4 className="text-xs font-semibold">{copy.title}</h4>
        <p className="text-xs text-muted-foreground">{copy.description}</p>
      </div>

      <div className="space-y-2 rounded-md bg-muted/40 px-3 py-2">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center gap-2 text-sm font-medium">
              {snapshot.baseImage}
              <Badge variant={status.variant}>{status.label}</Badge>
            </div>
            <p className="truncate text-xs text-muted-foreground">
              {snapshot.imageDigest ? `镜像 ${snapshot.imageDigest.slice(0, 19)}…` : copy.imageNotBuilt}
              {report ? ` · ${formatTime(report.checkedAt)}` : ""}
            </p>
          </div>
          <Button
            size="sm"
            className="shrink-0"
            onClick={() => void prepare()}
            disabled={disabled || preparing || !snapshot.selectedEngine}
          >
            {preparing && <Loader2 className="size-3.5 animate-spin" />}
            {preparing ? copy.preparing : action}
          </Button>
        </div>

        {report && (
          <ul className="divide-y">
            {report.steps.map((step) => (
              <li key={step.id} className="flex items-start gap-2 py-1.5 text-xs">
                {step.passed ? (
                  <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-success" />
                ) : (
                  <XCircle className="mt-0.5 size-3.5 shrink-0 text-destructive" />
                )}
                <div className="min-w-0 space-y-0.5">
                  <div>{stepLabel(step.id)}</div>
                  <p className="break-words text-[11px] text-muted-foreground">{step.detail}</p>
                </div>
              </li>
            ))}
          </ul>
        )}

        {preparing && <p className="text-[11px] text-muted-foreground">{copy.rebuildingNote}</p>}
        {!snapshot.imageReady && !preparing && (
          <p className="text-[11px] text-muted-foreground">{copy.firstBuildNote}</p>
        )}
        {error && <ErrorNotice variant="compact" message={error} />}
      </div>
    </div>
  );
}
