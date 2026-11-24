import { useEffect, useState } from "react";

import { api } from "@/lib/api";
import type { ProjectPolicy } from "@/lib/generated";

import { ConnectionsCard } from "./connections-card";
import { ContextPolicyCard } from "./context-policy-card";
import { GrantsCard } from "./grants-card";
import { ModelEndpointsCard } from "./model-endpoints-card";

export function SettingsView({ disabled, hasWorkspace }: { disabled: boolean; hasWorkspace: boolean }) {
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!hasWorkspace) {
      setPolicy(null);
      return;
    }
    let cancelled = false;
    api
      .projectPolicy()
      .then((next) => {
        if (!cancelled) {
          setPolicy(next);
        }
      })
      .catch((caught) => {
        if (!cancelled) {
          setError(String(caught));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [hasWorkspace]);

  return (
    <div className="space-y-4">
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}
      <ModelEndpointsCard disabled={disabled} />
      {hasWorkspace ? (
        <>
          <ContextPolicyCard disabled={disabled} policy={policy} onChange={setPolicy} />
          <ConnectionsCard disabled={disabled} />
          <GrantsCard disabled={disabled} policy={policy} onChange={setPolicy} />
        </>
      ) : (
        <p className="rounded-md border border-dashed p-4 text-sm text-muted-foreground">
          模型端点是应用级配置，无需工作区。选择工作区后，可继续配置该项目的连接、上下文策略与授权。
        </p>
      )}
    </div>
  );
}
