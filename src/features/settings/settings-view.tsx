import { useEffect, useState } from "react";

import { api } from "@/lib/api";
import type { ProjectPolicy } from "@/lib/generated";

import { ConnectionsCard } from "./connections-card";
import { ContextPolicyCard } from "./context-policy-card";
import { GrantsCard } from "./grants-card";
import { ModelEndpointsCard } from "./model-endpoints-card";

export function SettingsView({ disabled }: { disabled: boolean }) {
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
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
  }, []);

  return (
    <div className="space-y-4">
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}
      <ModelEndpointsCard disabled={disabled} />
      <ContextPolicyCard disabled={disabled} policy={policy} onChange={setPolicy} />
      <ConnectionsCard disabled={disabled} />
      <GrantsCard disabled={disabled} policy={policy} onChange={setPolicy} />
    </div>
  );
}
