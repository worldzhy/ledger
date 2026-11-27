import type { ProjectPolicy } from "@/lib/generated";
import { useDictionary } from "@/i18n/locale";

export function Rules({ policy }: { policy: ProjectPolicy | null }) {
  const dict = useDictionary().conversation.rules;
  if (!policy) return <p className="text-[11px] text-muted-foreground">{dict.loading}</p>;
  const samples = policy.context.samples;
  const rows: [string, string][] = [
    [dict.sampling, samples.allowedEndpoints.length > 0 ? `${samples.rows} ${dict.sampleRowsUnit}` : dict.samplingOff],
    [dict.whitelistColumns, samples.columns.length > 0 ? `${samples.columns.length} ${dict.columnsUnit}` : dict.none],
    [dict.toolGrants, `${policy.grants.length}${dict.grantsUnit}`],
    [dict.connectionGrants, `${policy.connectionGrants.length}${dict.grantsUnit}`],
    [dict.sampleEndpoints, `${samples.allowedEndpoints.length}${dict.endpointsUnit}`],
    [dict.tokenBudget, policy.context.tokenBudget > 0 ? `${policy.context.tokenBudget}` : dict.budgetUnlimited],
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
      <p className="text-[11px] text-muted-foreground">{dict.footer}</p>
    </div>
  );
}
