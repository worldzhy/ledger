import type { ProjectPolicy } from "@/lib/generated";

export function Rules({ policy }: { policy: ProjectPolicy | null }) {
  if (!policy) return <p className="text-[11px] text-muted-foreground">正在读取策略…</p>;
  const samples = policy.context.samples;
  const rows: [string, string][] = [
    ["采样", samples.allowedEndpoints.length > 0 ? `${samples.rows} 行` : "关闭"],
    ["白名单列", samples.columns.length > 0 ? `${samples.columns.length} 列` : "无"],
    ["工具授权", `${policy.grants.length} 条`],
    ["连接授权", `${policy.connectionGrants.length} 条`],
    ["样本端点", `${samples.allowedEndpoints.length} 个`],
    ["token 预算", policy.context.tokenBudget > 0 ? `${policy.context.tokenBudget}` : "不限"],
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
      <p className="text-[11px] text-muted-foreground">
        连接与工具的默认授权规则。编辑：在项目设置（齿轮图标）里改，或让 agent 在会话中调整。
      </p>
    </div>
  );
}
