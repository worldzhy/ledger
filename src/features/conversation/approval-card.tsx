import { ShieldCheck } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import type { ApprovalAction, ApprovalRequest } from "@/lib/generated";
import { actionLabel, categoryLabel, toolLabel } from "@/lib/labels";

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

  // Write-back approvals no longer render inside the conversation flow
  // (2026-12-01 spec): they live on the standalone pending-task page.
  // This card only handles generic tool approvals.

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

      <div className="mt-3 flex flex-wrap gap-2">
        <Button size="sm" disabled={disabled} onClick={() => onDecide("allowOnce")}>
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
