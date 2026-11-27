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
  const copy = useDictionary().settings.grants;
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const revoke = useCallback(
    async (tool: string, target: string, category: ToolCategory) => {
      setBusy(copy.busyRevokeProject);
      setError(null);
      try {
        onChange(await api.revokeGrant(tool, target, category));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange, copy],
  );

  const revokeConnection = useCallback(
    async (connectionId: string, resource: string, action: PolicyAction) => {
      setBusy(copy.busyRevokeConnection);
      setError(null);
      try {
        onChange(await api.revokeConnectionGrant(connectionId, resource, action));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [onChange, copy],
  );

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      {error && <ErrorNotice message={error} />}
      <div className="space-y-2">
        {policy?.grants.length === 0 && policy.connectionGrants.length === 0 && (
          <p className="text-sm text-muted-foreground">{copy.empty}</p>
        )}
        {policy?.connectionGrants.map((grant) => (
          <div
            key={`${grant.connectionId}-${grant.resource}-${grant.action}-${grant.fingerprint}`}
            className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
          >
            <span className="flex flex-wrap items-center gap-2">
              <Badge variant="outline">{copy.connectionGrantBadge}</Badge>
              <span className="font-mono">{grant.connectionId}</span>
              <span>{grant.resource === "*" ? copy.allResources : grant.resource}</span>
              <span className="text-muted-foreground">{policyActionLabel(grant.action)}</span>
            </span>
            <Button
              size="sm"
              variant="ghost"
              disabled={locked}
              onClick={() => void revokeConnection(grant.connectionId, grant.resource, grant.action)}
            >
              {copy.revoke}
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
              {copy.revoke}
            </Button>
          </div>
        ))}
      </div>
    </div>
  );
}
