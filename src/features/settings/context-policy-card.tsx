import { useCallback, useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { api, errorMessage } from "@/lib/api";
import type { ContextPolicy, ProjectPolicy, SamplePolicy, TestOutcome } from "@/lib/generated";

import { Notice } from "./notice";

export function ContextPolicyCard({
  disabled,
  policy,
  onChange,
}: {
  disabled: boolean;
  policy: ProjectPolicy | null;
  onChange: (policy: ProjectPolicy) => void;
}) {
  const [sampleColumns, setSampleColumns] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);

  useEffect(() => {
    if (policy) {
      setSampleColumns(policy.context.samples.columns.join(", "));
    }
  }, [policy]);

  const updateContext = useCallback(
    (patch: Partial<ContextPolicy>) => {
      if (!policy) {
        return;
      }
      onChange({ ...policy, context: { ...policy.context, ...patch } });
    },
    [onChange, policy],
  );

  const updateSamples = useCallback(
    (patch: Partial<SamplePolicy>) => {
      if (!policy) {
        return;
      }
      onChange({
        ...policy,
        context: {
          ...policy.context,
          samples: { ...policy.context.samples, ...patch },
        },
      });
    },
    [onChange, policy],
  );

  const saveContext = useCallback(async () => {
    if (!policy) {
      return;
    }
    setBusy("正在保存上下文策略");
    setError(null);
    try {
      const saved = await api.saveContextPolicy({
        ...policy.context,
        samples: {
          ...policy.context.samples,
          columns: sampleColumns
            .split(",")
            .map((column) => column.trim())
            .filter(Boolean),
        },
      });
      onChange(saved);
      setSampleColumns(saved.context.samples.columns.join(", "));
      setOutcome({ ok: true, detail: "上下文策略已保存。" });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [onChange, policy, sampleColumns]);

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <Card>
        <CardHeader>
          <CardTitle>上下文与样本</CardTitle>
          <CardDescription>
            默认只发送文件元数据与 CSV 结构。L3 样本需显式开启并列出白名单列，命中敏感列名的列会被剔除；L4
            原始数据只允许发往本机或私网端点。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3">
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="size-4"
              checked={policy?.context.samples.enabled ?? false}
              disabled={locked || !policy}
              onChange={(event) => updateSamples({ enabled: event.target.checked })}
            />
            发送 L3 样本
          </label>
          <div className="grid gap-2 md:grid-cols-[8rem_1fr]">
            <Input
              type="number"
              min={1}
              max={5}
              value={policy?.context.samples.rows ?? 3}
              disabled={locked || !policy}
              onChange={(event) => updateSamples({ rows: Math.min(5, Math.max(1, Number(event.target.value) || 1)) })}
            />
            <Input
              value={sampleColumns}
              placeholder="白名单列，逗号分隔，例如 id, amount"
              disabled={locked || !policy}
              spellCheck={false}
              onChange={(event) => setSampleColumns(event.target.value)}
            />
          </div>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="size-4"
              checked={policy?.context.samples.allowPublicEndpoint ?? false}
              disabled={locked || !policy}
              onChange={(event) => updateSamples({ allowPublicEndpoint: event.target.checked })}
            />
            允许把样本发到公网端点（原始数据仍不允许）
          </label>
          <div className="grid gap-2 md:grid-cols-[8rem_1fr]">
            <Input
              type="number"
              min={0}
              value={policy?.context.tokenBudget ?? 12000}
              disabled={locked || !policy}
              onChange={(event) => updateContext({ tokenBudget: Math.max(0, Number(event.target.value) || 0) })}
            />
            <p className="self-center text-xs text-muted-foreground">
              上下文 token 预算（0 表示不限制）。超出时先裁剪样本，再把文件元数据降级为一行。
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" disabled={locked || !policy} onClick={() => void saveContext()}>
              保存上下文策略
            </Button>
            <span className="text-xs text-muted-foreground">规则版本 context-v2</span>
          </div>
        </CardContent>
      </Card>
    </div>
  );
}
