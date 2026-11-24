import { EngineCard } from "@/features/run/engine-card";
import { EnvironmentCard } from "@/features/run/environment-card";
import type { AppSnapshot, EngineKind } from "@/lib/generated";

import { ModelEndpointsCard } from "./model-endpoints-card";

export function SettingsView({
  snapshot,
  disabled,
  onRefresh,
  onSelectEngine,
  onPrepare,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onRefresh: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepare: () => void;
}) {
  return (
    <div className="space-y-4">
      <ModelEndpointsCard disabled={disabled} />
      <section className="space-y-2">
        <h2 className="text-sm font-medium">执行环境</h2>
        <div className="grid gap-4 lg:grid-cols-2">
          <EngineCard
            engines={snapshot.engines}
            selected={snapshot.selectedEngine}
            disabled={disabled}
            onRefresh={onRefresh}
            onSelect={onSelectEngine}
          />
          <EnvironmentCard snapshot={snapshot} disabled={disabled} onPrepare={onPrepare} />
        </div>
      </section>
      <p className="rounded-md border border-dashed p-4 text-sm text-muted-foreground">
        数据连接、上下文规则与授权属于项目配置，请在“项目”页管理。
      </p>
    </div>
  );
}
