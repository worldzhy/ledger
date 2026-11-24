import { ModelEndpointsCard } from "./model-endpoints-card";

export function SettingsView({ disabled }: { disabled: boolean }) {
  return (
    <div className="space-y-4">
      <ModelEndpointsCard disabled={disabled} />
      <p className="rounded-md border border-dashed p-4 text-sm text-muted-foreground">
        数据连接、上下文规则与授权属于项目配置，请在“项目”页管理。
      </p>
    </div>
  );
}
