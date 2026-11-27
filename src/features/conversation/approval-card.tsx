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
  const copy = useDictionary().conversation.approval;
  return (
    <div className="rounded-md border border-amber-500/50 bg-amber-500/5 p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <ShieldCheck className="size-4 text-amber-600" />
        <span className="font-medium">
          {toolLabel(request.tool)}
          {copy.needsConfirmation}
        </span>
        <Badge variant="outline">{categoryLabel(request.category)}</Badge>
        <Badge variant="outline">{request.reversible ? copy.reversible : copy.irreversible}</Badge>
      </div>
      <p className="mt-2">{request.summary}</p>
      <ul className="mt-2 space-y-1 text-xs text-muted-foreground">
        <li>
          <span className="text-foreground">{copy.targetLabel}</span>
          <span className="font-mono">{request.target}</span>
        </li>
        <li>
          <span className="text-foreground">{copy.impactLabel}</span>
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
          {actionLabel("allowOnce")}
        </Button>
        {request.permanentAllowed && (
          <Button size="sm" variant="outline" disabled={disabled} onClick={() => onDecide("allowProject")}>
            {actionLabel("allowProject")}
          </Button>
        )}
        <Button size="sm" variant="ghost" disabled={disabled} onClick={() => onDecide("deny")}>
          {actionLabel("deny")}
        </Button>
      </div>
      {!request.permanentAllowed && <p className="mt-2 text-xs text-muted-foreground">{copy.noPermanentAllow}</p>}
    </div>
  );
}
