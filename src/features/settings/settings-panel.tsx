import { Database, Server, X } from "lucide-react";
import { useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { EngineCard } from "@/features/run/engine-card";
import { EnvironmentCard } from "@/features/run/environment-card";
import { SnapshotUsageCard } from "@/features/run/snapshot-usage-card";
import { AccountCard } from "@/features/settings/account-card";
import { ConnectionsCard } from "@/features/settings/connections-card";
import { ContextPolicyCard } from "@/features/settings/context-policy-card";
import { GrantsCard } from "@/features/settings/grants-card";
import { LanguageCard } from "@/features/settings/language-card";
import { ModelEndpointsCard } from "@/features/settings/model-endpoints-card";
import { PromptCapabilitiesCard } from "@/features/settings/prompt-capabilities-card";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { AppSnapshot, EngineKind, LanguagePreference, ProjectPolicy } from "@/lib/generated";

export type SettingsTab = "project" | "system";

type ProjectSection = "connections" | "context" | "capabilities" | "grants";
type SystemSection = "endpoints" | "capabilities" | "environment" | "snapshot" | "language" | "account";

type Props = {
  snapshot: AppSnapshot | null;
  tab: SettingsTab;
  onClose: () => void;
  disabled: boolean;
  hasProject: boolean;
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
  hasProject,
  capabilitiesRevision,
  onRefresh,
  onSelectEngine,
  onPrepareEnvironment,
}: Props) {
  const dict = useDictionary();
  const settingsCopy = dict.settings;
  const title = tab === "project" ? settingsCopy.title.project : settingsCopy.title.system;
  const Icon = tab === "project" ? Database : Server;
  const [projectSection, setProjectSection] = useState<ProjectSection>("connections");
  const [systemSection, setSystemSection] = useState<SystemSection>("endpoints");
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [policyError, setPolicyError] = useState<string | null>(null);

  const projectTabs: { id: ProjectSection; label: string }[] = [
    { id: "connections", label: settingsCopy.tabs.project.connections },
    { id: "context", label: settingsCopy.tabs.project.context },
    { id: "capabilities", label: settingsCopy.tabs.project.capabilities },
    { id: "grants", label: settingsCopy.tabs.project.grants },
  ];

  const systemTabs: { id: SystemSection; label: string }[] = [
    { id: "endpoints", label: settingsCopy.tabs.system.endpoints },
    { id: "capabilities", label: settingsCopy.tabs.system.capabilities },
    { id: "environment", label: settingsCopy.tabs.system.environment },
    { id: "snapshot", label: settingsCopy.tabs.system.snapshot },
    { id: "language", label: settingsCopy.tabs.system.language },
    { id: "account", label: settingsCopy.tabs.system.account },
  ];

  useEffect(() => {
    if (!hasProject) {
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
  }, [hasProject, snapshot?.projectDir]);

  const active = tab === "project" ? projectSection : systemSection;
  const sections = tab === "project" ? projectTabs : systemTabs;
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
          title={settingsCopy.close}
          aria-label={settingsCopy.close}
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
              <Section description={settingsCopy.sections.connectionsDescription}>
                {hasProject ? (
                  <ConnectionsCard disabled={disabled} />
                ) : (
                  <Placeholder>{settingsCopy.sections.connectionsPlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "context" && (
              <Section description={settingsCopy.sections.contextDescription}>
                {hasProject ? (
                  <div className="space-y-4">
                    {policyError && <p className="text-xs text-destructive">{policyError}</p>}
                    <ContextPolicyCard disabled={disabled} policy={policy} onChange={setPolicy} />
                  </div>
                ) : (
                  <Placeholder>{settingsCopy.sections.contextPlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "capabilities" && (
              <Section description={settingsCopy.sections.projectCapabilitiesDescription}>
                {hasProject ? (
                  <PromptCapabilitiesCard
                    source="project"
                    capabilitiesRevision={capabilitiesRevision}
                    disabled={disabled}
                  />
                ) : (
                  <Placeholder>{settingsCopy.sections.projectCapabilitiesPlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {projectSection === "grants" && (
              <Section description={settingsCopy.sections.grantsDescription}>
                {hasProject ? (
                  <div className="space-y-4">
                    {policyError && <p className="text-xs text-destructive">{policyError}</p>}
                    <GrantsCard disabled={disabled} policy={policy} onChange={setPolicy} />
                  </div>
                ) : (
                  <Placeholder>{settingsCopy.sections.grantsPlaceholder}</Placeholder>
                )}
              </Section>
            )}
          </div>
        ) : (
          <div className="space-y-8">
            {systemSection === "endpoints" && (
              <Section description={settingsCopy.sections.endpointsDescription}>
                <ModelEndpointsCard disabled={disabled} />
              </Section>
            )}

            {systemSection === "capabilities" && (
              <Section description={settingsCopy.sections.globalCapabilitiesDescription}>
                <PromptCapabilitiesCard
                  source="global"
                  capabilitiesRevision={capabilitiesRevision}
                  disabled={disabled}
                />
              </Section>
            )}

            {systemSection === "environment" && (
              <Section description={settingsCopy.sections.environmentDescription}>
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
                  <Placeholder>{settingsCopy.sections.environmentPlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {systemSection === "snapshot" && (
              <Section description={settingsCopy.sections.snapshotDescription}>
                {snapshot ? (
                  <SnapshotUsageCard projectDir={snapshot.projectDir} />
                ) : (
                  <Placeholder>{settingsCopy.sections.snapshotPlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {systemSection === "language" && (
              <Section description={settingsCopy.sections.languageDescription}>
                {snapshot ? (
                  <LanguageCard
                    preference={snapshot.language}
                    disabled={disabled}
                    onSelect={(preference: LanguagePreference) => {
                      void api.setLanguage(preference).then(onRefresh);
                    }}
                  />
                ) : (
                  <Placeholder>{settingsCopy.sections.languagePlaceholder}</Placeholder>
                )}
              </Section>
            )}

            {systemSection === "account" && (
              <Section description={settingsCopy.sections.accountDescription}>
                <AccountCard />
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
