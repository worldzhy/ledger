import { useCallback, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { api, errorMessage } from "@/lib/api";
import type { PolicyAction, ProjectPolicy, ToolCategory } from "@/lib/generated";
import { categoryLabel, policyActionLabel, toolLabel } from "@/lib/labels";

export function GrantsCard({
  disabled,
  policy,
  onChange,
}: {
  disabled: boolean;
  policy: ProjectPolicy | null;
  onChange: (policy: ProjectPolicy) => void;
}) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const revoke = useCallback(
    async (tool: string, target: string, category: ToolCategory) => {
      setBusy("正在撤销项目授权");
      setError(null);
      try {
        onChange(await api.revokeGrant(tool, target, category));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange],
  );

  const revokeConnection = useCallback(
    async (connectionId: string, resource: string, action: PolicyAction) => {
      setBusy("正在撤销连接授权");
      setError(null);
      try {
        onChange(await api.revokeConnectionGrant(connectionId, resource, action));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange],
  );

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}
      <Card>
        <CardHeader>
          <CardTitle>项目授权</CardTitle>
          <CardDescription>
            永久允许写入工作区的 .ledger/policy.json；连接授权按（连接、资源、动作）撤销。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          {policy?.grants.length === 0 && policy.connectionGrants.length === 0 && (
            <p className="text-sm text-muted-foreground">没有永久授权。</p>
          )}
          {policy?.connectionGrants.map((grant) => (
            <div
              key={`${grant.connectionId}-${grant.resource}-${grant.action}-${grant.fingerprint}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
            >
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant="outline">连接授权</Badge>
                <span className="font-mono">{grant.connectionId}</span>
                <span>{grant.resource === "*" ? "全部资源" : grant.resource}</span>
                <span className="text-muted-foreground">{policyActionLabel(grant.action)}</span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={locked}
                onClick={() => void revokeConnection(grant.connectionId, grant.resource, grant.action)}
              >
                撤销
              </Button>
            </div>
          ))}
          {policy?.grants.map((grant) => (
            <div
              key={`${grant.tool}-${grant.target}-${grant.category}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
            >
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant="outline">{toolLabel(grant.tool)}</Badge>
                <span className="font-mono">{grant.target.split("#")[0]}</span>
                <span className="text-muted-foreground">{categoryLabel(grant.category)}</span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={locked}
                onClick={() => void revoke(grant.tool, grant.target, grant.category)}
              >
                撤销
              </Button>
            </div>
          ))}
        </CardContent>
      </Card>
    </div>
  );
}
