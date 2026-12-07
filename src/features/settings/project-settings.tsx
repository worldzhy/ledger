import { Settings2 } from "lucide-react";
import { useEffect, useState } from "react";

import { ConnectionsCard } from "@/features/settings/connections-card";
import { ContextPolicyCard } from "@/features/settings/context-policy-card";
import { GrantsCard } from "@/features/settings/grants-card";
import { PromptCapabilitiesCard } from "@/features/settings/prompt-capabilities-card";
import { SettingsPanel } from "@/features/settings/settings-panel";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ProjectPolicy } from "@/lib/generated";

type ProjectSection = "connections" | "context" | "capabilities" | "grants";

type Props = {
  disabled: boolean;
  hasProject: boolean;
  capabilitiesRevision: number;
  onClose: () => void;
};

/**
 * Project settings panel: hosts 4 inner section tabs (connections / context /
 * capabilities / grants). Owns its own active-tab state and the shared project
 * policy fetch.
 */
export function ProjectSettings({ disabled, hasProject, capabilitiesRevision, onClose }: Props) {
  const dict = useDictionary();
  const settingsCopy = dict.settings;
  const [section, setSection] = useState<ProjectSection>("connections");
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [policyError, setPolicyError] = useState<string | null>(null);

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
        if (!cancelled) setPolicy(loaded);
      })
      .catch((caught) => {
        if (!cancelled) setPolicyError(errorMessage(caught));
      });
    return () => {
      cancelled = true;
    };
  }, [hasProject]);

  const tabs = [
    { id: "connections", label: settingsCopy.tabs.project.connections },
    { id: "context", label: settingsCopy.tabs.project.context },
    { id: "capabilities", label: settingsCopy.tabs.project.capabilities },
    { id: "grants", label: settingsCopy.tabs.project.grants },
  ];

  return (
    <SettingsPanel
      title={settingsCopy.title.project}
      icon={<Settings2 className="size-4" />}
      closeLabel={settingsCopy.close}
      disabled={disabled}
      onClose={onClose}
      tabs={tabs}
      activeTab={section}
      onSelectTab={(id) => setSection(id as ProjectSection)}
    >
      <div className="space-y-8">
        {section === "connections" && (
          <Section description={settingsCopy.sections.connectionsDescription}>
            {hasProject ? (
              <ConnectionsCard disabled={disabled} />
            ) : (
              <Placeholder>{settingsCopy.sections.connectionsPlaceholder}</Placeholder>
            )}
          </Section>
        )}

        {section === "context" && (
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

        {section === "capabilities" && (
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

        {section === "grants" && (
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
    </SettingsPanel>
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
