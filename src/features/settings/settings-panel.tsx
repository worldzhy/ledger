import { Database, Server, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { EngineCard } from "@/features/run/engine-card";
import { EnvironmentCard } from "@/features/run/environment-card";
import { SnapshotUsageCard } from "@/features/run/snapshot-usage-card";
import { ConnectionsCard } from "@/features/settings/connections-card";
import { ModelEndpointsCard } from "@/features/settings/model-endpoints-card";
import type { AppSnapshot, EngineKind } from "@/lib/generated";

export type SettingsTab = "project" | "system";

type Props = {
  snapshot: AppSnapshot | null;
  tab: SettingsTab;
  onClose: () => void;
  disabled: boolean;
  hasWorkspace: boolean;
  onRefresh: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepareEnvironment: () => Promise<string | null>;
};

export function SettingsPanel({
  snapshot,
  tab,
  onClose,
  disabled,
  hasWorkspace,
  onRefresh,
  onSelectEngine,
  onPrepareEnvironment,
}: Props) {
  const title = tab === "project" ? "项目设置" : "系统设置";
  const Icon = tab === "project" ? Database : Server;

  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
      {/* Header: title + close */}
      <header className="flex h-10 shrink-0 items-center justify-between gap-3 border-b px-3">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <Icon className="size-4 text-muted-foreground" />
          {title}
        </div>
        <Button
          size="icon"
          variant="ghost"
          className="h-7 w-7"
          title="关闭设置"
          aria-label="关闭设置"
          disabled={disabled}
          onClick={onClose}
        >
          <X className="size-3.5" />
        </Button>
      </header>

      {/* Content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-6">
        {tab === "project" ? (
          <div className="space-y-8">
            <Section
              title="数据连接"
              description="PostgreSQL / Snowflake / S3 / HTTP / SQLite 连接，凭证写入系统钥匙串。"
            >
              {hasWorkspace ? (
                <ConnectionsCard disabled={disabled} />
              ) : (
                <div className="rounded-md bg-muted/50 px-3 py-2 text-sm text-muted-foreground">
                  请先在左侧项目选择器中选择一个项目目录，然后在这里配置该项目的数据连接。
                </div>
              )}
            </Section>

            <Section title="上下文策略" description="采样行数、白名单列、公网访问限制。">
              <Placeholder>上下文采样规则、白名单列配置、授权规则管理。</Placeholder>
            </Section>

            <Section title="项目技能" description="可复用的指令模板。">
              <Placeholder>项目级的技能（RepeatableTask）管理，与左栏技能区同步。</Placeholder>
            </Section>
          </div>
        ) : (
          <div className="space-y-8">
            <Section title="模型端点" description="OpenAI 兼容 Chat Completions 接口；凭证写入系统钥匙串。">
              <ModelEndpointsCard disabled={disabled} />
            </Section>

            <Section title="容器与自检" description="复用本机已安装的容器引擎；自检通过才会标记就绪。">
              {snapshot ? (
                <div className="space-y-6">
                  <EngineCard
                    engines={snapshot.engines}
                    selected={snapshot.selectedEngine}
                    disabled={disabled}
                    onSelect={onSelectEngine}
                    onRefresh={onRefresh}
                  />
                  <EnvironmentCard snapshot={snapshot} disabled={disabled} onPrepare={onPrepareEnvironment} />
                </div>
              ) : (
                <Placeholder>正在读取执行环境状态…</Placeholder>
              )}
            </Section>

            {snapshot && (
              <Section title="工作区快照" description="运行前完整复制工作区，仅保留最近 20 次，更早的自动清理。">
                <SnapshotUsageCard workspace={snapshot.workspace} />
              </Section>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

function Section({ title, description, children }: { title: string; description?: string; children: React.ReactNode }) {
  return (
    <div className="space-y-3">
      <div>
        <h3 className="text-sm font-semibold tracking-tight">{title}</h3>
        {description && <p className="mt-0.5 text-xs text-muted-foreground">{description}</p>}
      </div>
      {children}
    </div>
  );
}

function Placeholder({ children }: { children: React.ReactNode }) {
  return <div className="rounded-md bg-muted/50 px-3 py-2 text-xs text-muted-foreground">{children}</div>;
}
