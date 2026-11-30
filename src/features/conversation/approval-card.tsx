import { ShieldCheck } from "lucide-react";
import { useCallback, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { ApprovalAction, ApprovalRequest, Catalog } from "@/lib/generated";
import { actionLabel, categoryLabel, toolLabel } from "@/lib/labels";

import { useTargetColumns, DeliverApprovalSection } from "./deliver-approval-section";

export function ApprovalCard({
  request,
  disabled,
  onDecide,
}: {
  request: ApprovalRequest;
  disabled: boolean;
  onDecide: (action: ApprovalAction) => void;
}) {
  const dict = useDictionary().conversation.approval;
  const labels = useDictionary().labels;

  const loadCatalog = useCallback(async (): Promise<Catalog | null> => {
    if (!request.deliverPlan) return null;
    return api.dataDiscover(request.deliverPlan.connectionId);
  }, [request.deliverPlan]);
  const { catalog, loading, error } = useTargetColumns(request.deliverPlan ?? null, loadCatalog);

  // An apply approval can only be granted while the resident preview is
  // stable (AC-2): an empty, stale or blocked preview keeps approve disabled.
  const apply = request.deliverPlan ?? null;
  const [applyApproveable, setApplyApproveable] = useState(false);
  const approveDisabled = disabled || (apply != null && !applyApproveable);

  return (
    <div className="rounded-md border border-amber-500/50 bg-amber-500/5 p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <ShieldCheck className="size-4 text-amber-600" />
        <span className="font-medium">
          {toolLabel(labels, request.tool)}
          {dict.needsConfirmation}
        </span>
        <Badge variant="outline">{categoryLabel(labels, request.category)}</Badge>
        <Badge variant="outline">{request.reversible ? dict.reversible : dict.irreversible}</Badge>
      </div>
      <p className="mt-2">{request.summary}</p>
      <ul className="mt-2 space-y-1 text-xs text-muted-foreground">
        <li>
          <span className="text-foreground">{dict.targetLabel}</span>
          <span className="font-mono">{request.target}</span>
        </li>
        <li>
          <span className="text-foreground">{dict.impactLabel}</span>
          {request.impact}
        </li>
        {request.fields.map((field) => (
          <li key={field} className="break-all">
            {field}
          </li>
        ))}
      </ul>

      {apply && (
        <DeliverApprovalSection
          plan={apply}
          source={request.deliverSource ?? null}
          taskRunId={request.deliverTaskRunId ?? null}
          catalog={catalog}
          catalogLoading={loading}
          catalogError={error}
          onApproveableChange={setApplyApproveable}
        />
      )}

      <div className="mt-3 flex flex-wrap gap-2">
        <Button size="sm" disabled={approveDisabled} onClick={() => onDecide("allowOnce")}>
          {actionLabel(labels, "allowOnce")}
        </Button>
        {request.permanentAllowed && (
          <Button size="sm" variant="outline" disabled={disabled} onClick={() => onDecide("allowProject")}>
            {actionLabel(labels, "allowProject")}
          </Button>
        )}
        <Button size="sm" variant="ghost" disabled={disabled} onClick={() => onDecide("deny")}>
          {actionLabel(labels, "deny")}
        </Button>
      </div>
      {!request.permanentAllowed && <p className="mt-2 text-xs text-muted-foreground">{dict.noPermanentAllow}</p>}
    </div>
  );
}
