import { Cable, Camera, CircleUserRound, Container, Settings2, SquareTerminal, type LucideIcon } from "lucide-react";

import { EngineCard } from "@/features/run/engine-card";
import { EnvironmentCard } from "@/features/run/environment-card";
import { SnapshotUsageCard } from "@/features/run/snapshot-usage-card";
import { AccountCard } from "@/features/settings/account-card";
import { LanguageCard } from "@/features/settings/language-card";
import { ModelEndpointsCard } from "@/features/settings/model-endpoints-card";
import { PromptCapabilitiesCard } from "@/features/settings/prompt-capabilities-card";
import { SettingsPanel } from "@/features/settings/settings-panel";
import { useDictionary } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { AppSnapshot, EngineKind, LanguagePreference } from "@/lib/generated";

export type SystemSection = "general" | "endpoints" | "capabilities" | "environment" | "snapshot" | "account";

export const SYSTEM_SECTION_ICONS: Record<SystemSection, LucideIcon> = {
  general: Settings2,
  endpoints: Cable,
  capabilities: SquareTerminal,
  environment: Container,
  snapshot: Camera,
  account: CircleUserRound,
};

type Props = {
  section: SystemSection;
  snapshot: AppSnapshot | null;
  disabled: boolean;
  capabilitiesRevision: number;
  onRefresh: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepareEnvironment: () => Promise<string | null>;
  onClose: () => void;
};

/**
 * System settings panel: hosts a single section (opened directly from the
 * bottom-left menu). Carries zero inner tabs, so SettingsPanel renders no nav
 * row — the title bar is the only chrome.
 */
export function SystemSettings({
  section,
  snapshot,
  disabled,
  capabilitiesRevision,
  onRefresh,
  onSelectEngine,
  onPrepareEnvironment,
  onClose,
}: Props) {
  const dict = useDictionary();
  const settingsCopy = dict.settings;
  const SectionIcon = SYSTEM_SECTION_ICONS[section];

  return (
    <SettingsPanel
      title={settingsCopy.tabs.system[section]}
      icon={<SectionIcon className="size-4" />}
      closeLabel={settingsCopy.close}
      disabled={disabled}
      onClose={onClose}
    >
      <div className="space-y-8">
        {section === "general" && (
          <Section description={settingsCopy.sections.generalDescription}>
            {snapshot ? (
              <LanguageCard
                preference={snapshot.language}
                disabled={disabled}
                onSelect={(preference: LanguagePreference) => {
                  void api.setLanguage(preference).then(onRefresh);
                }}
              />
            ) : (
              <Placeholder>{settingsCopy.sections.generalPlaceholder}</Placeholder>
            )}
          </Section>
        )}

        {section === "endpoints" && (
          <Section description={settingsCopy.sections.endpointsDescription}>
            <ModelEndpointsCard disabled={disabled} />
          </Section>
        )}

        {section === "capabilities" && (
          <Section description={settingsCopy.sections.globalCapabilitiesDescription}>
            <PromptCapabilitiesCard source="global" capabilitiesRevision={capabilitiesRevision} disabled={disabled} />
          </Section>
        )}

        {section === "environment" && (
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

        {section === "snapshot" && (
          <Section description={settingsCopy.sections.snapshotDescription}>
            {snapshot ? (
              <SnapshotUsageCard projectDir={snapshot.projectDir} />
            ) : (
              <Placeholder>{settingsCopy.sections.snapshotPlaceholder}</Placeholder>
            )}
          </Section>
        )}

        {section === "account" && (
          <Section description={settingsCopy.sections.accountDescription}>
            <AccountCard />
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
