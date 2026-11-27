import { Database, Server, X } from "lucide-react";
import { useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { EngineCard } from "@/features/run/engine-card";
import { EnvironmentCard } from "@/features/run/environment-card";
import { SnapshotUsageCard } from "@/features/run/snapshot-usage-card";
import { ConnectionsCard } from "@/features/settings/connections-card";
import { ContextPolicyCard } from "@/features/settings/context-policy-card";
import { GrantsCard } from "@/features/settings/grants-card";
import { LanguageCard } from "@/features/settings/language-card";
import { ModelEndpointsCard } from "@/features/settings/model-endpoints-card";
import { PromptCapabilitiesCard } from "@/features/settings/prompt-capabilities-card";
import { api, errorMessage } from "@/lib/api";
import type { AppSnapshot, EngineKind, LanguagePreference, ProjectPolicy } from "@/lib/generated";

export type SettingsTab = "project" | "system";

type ProjectSection = "connections" | "context" | "capabilities" | "grants";
type SystemSection = "endpoints" | "capabilities" | "environment" | "snapshot" | "language";

const PROJECT_TABS: { id: ProjectSection; label: string }[] = [
  { id: "connections", label: "数据连接" },
  { id: "context", label: "上下文" },
  { id: "capabilities", label: "命令与技能" },
  { id: "grants", label: "授权" },
];

const SYSTEM_TABS: { id: SystemSection; label: string }[] = [
  { id: "endpoints", label: "模型端点" },
  { id: "capabilities", label: "命令与技能" },
  { id: "environment", label: "运行环境" },
  { id: "snapshot", label: "工作区快照" },
  { id: "language", label: "语言" },
];

type Props = {
  snapshot: AppSnapshot | null;
  tab: SettingsTab;
  onClose: () => void;
  disabled: boolean;
  hasWorkspace: boolean;
  capabilitiesRevision: number;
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
  capabilitiesRevision,
  onRefresh,
  onSelectEngine,
  onPrepareEnvironment,
}: Props) {
  const title = tab === "project" ? "项目设置" : "系统设置";
  const Icon = tab === "project" ? Database : Server;
  const [projectSection, setProjectSection] = useState<ProjectSection>("connections");
  const [systemSection, setSystemSection] = useState<SystemSection>("endpoints");
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [policyError, setPolicyError] = useState<string | null>(null);

  useEffect(() => {
    if (!hasWorkspace) {
      setPolicy(null);
      return;
    }
    let cancelled = false;
    setPolicyError(null);
    api
      .projectPolicy()
      .then((loaded) => {
        if (!cancelled) {
          setPolicy(loaded);
        }
      })
      .catch((caught) => {
        if (!cancelled) {
          setPolicyError(errorMessage(caught));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [hasWorkspace, snapshot?.workspace]);

  const active = tab === "project" ? projectSection : systemSection;
  const sections = tab === "project" ? PROJECT_TABS : SYSTEM_TABS;
  const select = (id: ProjectSection | SystemSection) => {
    if (tab === "project") {
      setProjectSection(id as ProjectSection);
    } else {
      setSystemSection(id as SystemSection);
    }
  };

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

      {/* Sections of the current tab */}
      <nav className="flex shrink-0 items-center gap-1 border-b px-2 py-1.5">
        {sections.map((section) => (
          <Button
            key={section.id}
            size="sm"
            variant={active === section.id ? "secondary" : "ghost"}
            className="h-7 px-2 text-xs"
            disabled={disabled}
            onClick={() => select(section.id)}
          >
            {section.label}
          </Button>
        ))}
      </nav>

      {/* Content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-6">
        {tab === "project" ? (
          <div className="space-y-8">
            {projectSection === "connections" && (
              <Section description="PostgreSQL / Snowflake / S3 / HTTP / SQLite 连接，凭证写入系统钥匙串。">
                {hasWorkspace ? (
                  <ConnectionsCard disabled={disabled} />
                ) : (
                  <Placeholder>请先在左侧项目选择器中选择一个项目目录，然后在这里配置该项目的数据连接。</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "context" && (
              <Section description="控制发给模型的文件元数据与结构统计：CSV / Excel / JSON / PDF / Word，加上数据样本与上下文预算。完整文件内容仅在显式调用模型时发送，且仅限本机或私网。">
                {hasWorkspace ? (
                  <div className="space-y-4">
                    {policyError && <p className="text-xs text-destructive">{policyError}</p>}
                    <ContextPolicyCard disabled={disabled} policy={policy} onChange={setPolicy} />
                  </div>
                ) : (
                  <Placeholder>请先在左侧项目选择器中选择一个项目目录，然后在这里配置上下文策略。</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "capabilities" && (
              <Section description="项目命令与技能保存在 .ledger，仅当前项目使用；与全局同名时在 / 浮窗中覆盖全局定义。">
                {hasWorkspace ? (
                  <PromptCapabilitiesCard
                    source="project"
                    capabilitiesRevision={capabilitiesRevision}
                    disabled={disabled}
                  />
                ) : (
                  <Placeholder>请先选择一个项目目录，然后在这里管理项目命令与技能。</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "grants" && (
              <Section description="永久允许的工具、工作区文件与连接资源；每条授权都可以单独撤销。">
                {hasWorkspace ? (
                  <div className="space-y-4">
                    {policyError && <p className="text-xs text-destructive">{policyError}</p>}
                    <GrantsCard disabled={disabled} policy={policy} onChange={setPolicy} />
                  </div>
                ) : (
                  <Placeholder>请先在左侧项目选择器中选择一个项目目录，然后在这里查看项目授权。</Placeholder>
                )}
              </Section>
            )}
          </div>
        ) : (
          <div className="space-y-8">
            {systemSection === "endpoints" && (
              <Section description="OpenAI 兼容 Chat Completions 接口；凭证写入系统钥匙串。">
                <ModelEndpointsCard disabled={disabled} />
              </Section>
            )}

            {systemSection === "capabilities" && (
              <Section description="全局命令与技能保存在应用配置目录，所有项目共享。命令填入输入框，技能注入下一次 Agent 请求。">
                <PromptCapabilitiesCard
                  source="global"
                  capabilitiesRevision={capabilitiesRevision}
                  disabled={disabled}
                />
              </Section>
            )}

            {systemSection === "environment" && (
              <Section description="复用本机已安装的容器引擎；自检通过才会标记就绪。">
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
            )}

            {systemSection === "snapshot" && (
              <Section description="运行前完整复制工作区，仅保留最近 20 次，更早的自动清理。">
                {snapshot ? (
                  <SnapshotUsageCard workspace={snapshot.workspace} />
                ) : (
                  <Placeholder>正在读取工作区状态…</Placeholder>
                )}
              </Section>
            )}

            {systemSection === "language" && (
              <Section description="选择应用界面的显示语言。">
                {snapshot ? (
                  <LanguageCard
                    preference={snapshot.language}
                    disabled={disabled}
                    onSelect={(preference: LanguagePreference) => {
                      void api.setLanguage(preference).then(onRefresh);
                    }}
                  />
                ) : (
                  <Placeholder>正在读取语言偏好…</Placeholder>
                )}
              </Section>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

function Section({ description, children }: { description?: string; children: React.ReactNode }) {
  return (
    <div className="space-y-3">
      {description && <p className="text-xs text-muted-foreground">{description}</p>}
      {children}
    </div>
  );
}

function Placeholder({ children }: { children: React.ReactNode }) {
  return <div className="rounded-md bg-muted/50 px-3 py-2 text-xs text-muted-foreground">{children}</div>;
}
