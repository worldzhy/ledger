import { useState } from "react";
import { CheckCircle2, Loader2, XCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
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
      ? { label: "自检通过", variant: "success" as const }
      : { label: "自检未通过", variant: "destructive" as const }
    : snapshot.imageReady
      ? { label: "未自检", variant: "outline" as const }
      : { label: "未构建", variant: "outline" as const };
  const action = !snapshot.imageReady ? "构建并自检" : report ? "重新自检" : "运行自检";

  return (
    <div className="space-y-2">
      <div className="space-y-1">
        <h4 className="text-xs font-semibold">执行环境</h4>
        <p className="text-xs text-muted-foreground">构建基础镜像并运行能力自检，通过后才标记就绪。</p>
      </div>

      <div className="space-y-2 rounded-md bg-muted/40 px-3 py-2">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center gap-2 text-sm font-medium">
              {snapshot.baseImage}
              <Badge variant={status.variant}>{status.label}</Badge>
            </div>
            <p className="truncate text-xs text-muted-foreground">
              {snapshot.imageDigest ? `镜像 ${snapshot.imageDigest.slice(0, 19)}…` : "尚未构建基础镜像"}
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
            {preparing ? "正在准备…" : action}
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

        {preparing && (
          <p className="text-[11px] text-muted-foreground">正在重建基础镜像并下载工具链，视网络可能需要十几分钟。</p>
        )}
        {!snapshot.imageReady && !preparing && (
          <p className="text-[11px] text-muted-foreground">首次构建会下载工具链，需要可访问包源。</p>
        )}
        {error && <ErrorNotice variant="compact" message={error} />}
      </div>
    </div>
  );
}
