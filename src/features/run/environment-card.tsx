import { CheckCircle2, XCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import type { AppSnapshot } from "@/lib/generated";
import { formatTime, stepLabel } from "@/lib/labels";

export function EnvironmentCard({
  snapshot,
  disabled,
  onPrepare,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onPrepare: () => void;
}) {
  const report = snapshot.selfCheck;
  return (
    <Card>
      <CardHeader>
        <div className="space-y-1">
          <CardTitle>执行环境</CardTitle>
          <CardDescription>
            构建基础镜像并运行能力自检，自检通过才标记就绪。
          </CardDescription>
        </div>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="flex items-center justify-between text-sm">
          <span className="text-muted-foreground">基础镜像</span>
          <span className="font-mono text-xs">{snapshot.baseImage}</span>
        </div>
        <div className="flex items-center justify-between text-sm">
          <span className="text-muted-foreground">镜像状态</span>
          {snapshot.imageReady ? (
            <Badge variant="secondary">已构建</Badge>
          ) : (
            <Badge variant="outline">未构建</Badge>
          )}
        </div>
        {snapshot.imageDigest && (
          <div className="flex items-center justify-between gap-3 text-sm">
            <span className="text-muted-foreground">镜像摘要</span>
            <span className="break-all font-mono text-xs">
              {snapshot.imageDigest}
            </span>
          </div>
        )}

        {report && (
          <div className="rounded-md border">
            <div className="flex items-center justify-between border-b px-3 py-2 text-sm">
              <div className="flex items-center gap-2">
                <span>能力自检</span>
                {report.passed ? (
                  <Badge variant="success">通过</Badge>
                ) : (
                  <Badge variant="destructive">未通过</Badge>
                )}
              </div>
              <span className="text-xs text-muted-foreground">
                {formatTime(report.checkedAt)}
              </span>
            </div>
            <ul className="divide-y">
              {report.steps.map((step) => (
                <li
                  key={step.id}
                  className="flex items-start gap-2 px-3 py-2 text-sm"
                >
                  {step.passed ? (
                    <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-success" />
                  ) : (
                    <XCircle className="mt-0.5 size-4 shrink-0 text-destructive" />
                  )}
                  <div className="min-w-0 space-y-0.5">
                    <div>{stepLabel(step.id)}</div>
                    <p className="break-words text-xs text-muted-foreground">
                      {step.detail}
                    </p>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}

        <Button
          size="sm"
          onClick={onPrepare}
          disabled={disabled || !snapshot.selectedEngine}
        >
          {snapshot.selfCheck?.passed ? "重新自检" : "准备执行环境"}
        </Button>
        {!snapshot.imageReady && (
          <p className="text-xs text-muted-foreground">
            首次准备会构建基础镜像并下载工具链，需要可访问包源。
          </p>
        )}
      </CardContent>
    </Card>
  );
}
