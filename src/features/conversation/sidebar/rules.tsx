import type { ProjectPolicy } from "@/lib/generated";
import { useDictionary } from "@/i18n/locale";

export function Rules({ policy }: { policy: ProjectPolicy | null }) {
  const copy = useDictionary().conversation.rules;
  if (!policy) return <p className="text-[11px] text-muted-foreground">{copy.loading}</p>;
  const samples = policy.context.samples;
  const rows: [string, string][] = [
    [copy.sampling, samples.allowedEndpoints.length > 0 ? `${samples.rows} ${copy.sampleRowsUnit}` : copy.samplingOff],
    [copy.whitelistColumns, samples.columns.length > 0 ? `${samples.columns.length} ${copy.columnsUnit}` : copy.none],
    [copy.toolGrants, `${policy.grants.length}${copy.grantsUnit}`],
    [copy.connectionGrants, `${policy.connectionGrants.length}${copy.grantsUnit}`],
    [copy.sampleEndpoints, `${samples.allowedEndpoints.length}${copy.endpointsUnit}`],
    [copy.tokenBudget, policy.context.tokenBudget > 0 ? `${policy.context.tokenBudget}` : copy.budgetUnlimited],
  ];
  return (
    <div className="space-y-3">
      <dl className="space-y-1.5">
        {rows.map(([label, value]) => (
          <div key={label} className="flex items-center justify-between gap-2 text-[11px]">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="font-medium">{value}</dd>
          </div>
        ))}
      </dl>
      <p className="text-[11px] text-muted-foreground">{copy.footer}</p>
    </div>
  );
}
