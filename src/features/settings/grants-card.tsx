import { useCallback, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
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
  const labels = useDictionary().labels;
  const dict = useDictionary().settings.grants;
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const revoke = useCallback(
    async (tool: string, target: string, category: ToolCategory) => {
      setBusy(dict.busyRevokeProject);
      setError(null);
      try {
        onChange(await api.revokeGrant(tool, target, category));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange, dict],
  );

  const revokeConnection = useCallback(
    async (connectionId: string, resource: string, action: PolicyAction) => {
      setBusy(dict.busyRevokeConnection);
      setError(null);
      try {
        onChange(await api.revokeConnectionGrant(connectionId, resource, action));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange, dict],
  );

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      {error && <ErrorNotice message={error} />}
      <div className="space-y-2">
        {policy?.grants.length === 0 && policy.connectionGrants.length === 0 && (
          <p className="text-sm text-muted-foreground">{dict.empty}</p>
        )}
        {policy?.connectionGrants.map((grant) => (
          <div
            key={`${grant.connectionId}-${grant.resource}-${grant.action}-${grant.fingerprint}`}
            className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
          >
            <span className="flex flex-wrap items-center gap-2">
              <Badge variant="outline">{dict.connectionGrantBadge}</Badge>
              <span className="font-mono">{grant.connectionId}</span>
              <span>{grant.resource === "*" ? dict.allResources : grant.resource}</span>
              <span className="text-muted-foreground">{policyActionLabel(labels, grant.action)}</span>
            </span>
            <Button
              size="sm"
              variant="ghost"
              disabled={locked}
              onClick={() => void revokeConnection(grant.connectionId, grant.resource, grant.action)}
            >
              {dict.revoke}
            </Button>
          </div>
        ))}
        {policy?.grants.map((grant) => (
          <div
            key={`${grant.tool}-${grant.target}-${grant.category}`}
            className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
          >
            <span className="flex flex-wrap items-center gap-2">
              <Badge variant="outline">{toolLabel(labels, grant.tool)}</Badge>
              <span className="font-mono">{grant.target.split("#")[0]}</span>
              <span className="text-muted-foreground">{categoryLabel(labels, grant.category)}</span>
            </span>
            <Button
              size="sm"
              variant="ghost"
              disabled={locked}
              onClick={() => void revoke(grant.tool, grant.target, grant.category)}
            >
              {dict.revoke}
            </Button>
          </div>
        ))}
      </div>
    </div>
  );
}
