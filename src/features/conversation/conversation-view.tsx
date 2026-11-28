import { useEffect, useState } from "react";
import {
  Eye,
  GitBranch,
  ListChecks,
  Network,
  PanelRight,
  ShieldCheck,
  ClipboardList,
  Settings2,
  User,
} from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Tooltip } from "@/components/ui/tooltip";
import { SettingsPanel, type SettingsTab } from "@/features/settings/settings-panel";
import { InspectorPanel, type InspectorTab, type InspectorTabKey } from "@/features/inspector/inspector-panel";
import { ProjectSelector } from "@/features/conversation/project-selector";
import { ViewShell } from "@/features/shell/view-shell";
import { useDictionary } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { AppSnapshot, EngineKind, RepeatableTask, RunRecord } from "@/lib/generated";

import { Composer } from "./composer";
import { MessageList } from "./message-list";
import { ConversationSidePanel } from "./sidebar";
import { useConversation } from "./use-conversation";
import { useConversationSidebar } from "./sidebar/use-conversation-sidebar";

export function ConversationView({
  snapshot,
  projectDir,
  projects,
  disabled,
  runs,
  inspectorTab,
  onInspectorTabChange,
  settingsTab,
  onSettingsTabChange,
  onOpenRun,
  onSwitchProject,
  onCreateProject,
  onReloadSnapshot,
  onRefreshSnapshot,
  onSelectEngine,
  onPrepareEnvironment,
  onRunTask,
  onRetryAnalysis,
}: {
  snapshot: AppSnapshot | null;
  projectDir: string | null;
  projects: string[];
  disabled: boolean;
  runs: RunRecord[];
  inspectorTab: string | null;
  onInspectorTabChange: (tab: string | null) => void;
  settingsTab: SettingsTab | null;
  onSettingsTabChange: (tab: SettingsTab | null) => void;
  onOpenRun: (runId: string) => void;
  onSwitchProject: (path: string) => void;
  onCreateProject: (path: string, example?: string) => Promise<string | null>;
  onReloadSnapshot: () => void;
  onRefreshSnapshot: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepareEnvironment: () => Promise<string | null>;
  onRunTask: (task: RepeatableTask) => void;
  onRetryAnalysis: (analysisId: string) => void | Promise<void>;
}) {
  const [tasksRevision, setTasksRevision] = useState(0);

  const {
    active,
    streaming,
    approvals,
    records,
    capabilitiesRevision,
    draft,
    setDraft,
    error,
    clearError,
    dataFiles,
    policy,
    diffs,
    previewDiff,
    diffPreview,
    clearDiffPreview,
    diffError,
    bottom,
    locked,
    send,
    decide,
    importFile,
    insertReference,
    refreshContext,
  } = useConversation({
    projectDir,
    disabled,
    onTurnEnd: onReloadSnapshot,
    onTasksChanged: () => setTasksRevision((current) => current + 1),
  });

  const [activeRunId, setActiveRunId] = useState<string | null>(null);

  useEffect(() => {
    if (activeRunId && !runs.some((run) => run.id === activeRunId)) {
      setActiveRunId(null);
    }
  }, [activeRunId, runs]);
  const activeRun = runs.find((run) => run.id === activeRunId) ?? null;

  const sidebar = useConversationSidebar({
    projectDir,
    locked,
    loading: false,
    dataFiles,
    diffs,
    policy,
    activeRun,
    tasksRevision,
    importFile,
    insertReference,
    previewDiff,
    onRunTask,
    onOpenSettings: () => onSettingsTabChange("project"),
    onInspectorTab: onInspectorTabChange,
  });
  const { workbench } = sidebar;

  const currentTab = inspectorTab as InspectorTabKey | null;
  const dict = useDictionary().conversation;

  const TABS: InspectorTab[] = [
    { key: "approvals", label: dict.tabs.approvals, icon: <ShieldCheck className="size-4" />, count: approvals.length },
    { key: "lineage", label: dict.tabs.lineage, icon: <GitBranch className="size-4" /> },
    { key: "dag", label: dict.tabs.dag, icon: <Network className="size-4" /> },
    { key: "review", label: dict.tabs.review, icon: <ListChecks className="size-4" /> },
    { key: "preview", label: dict.tabs.preview, icon: <Eye className="size-4" /> },
    { key: "runs", label: dict.tabs.runs, icon: <ClipboardList className="size-4" />, count: runs.length },
  ];

  /** Roll the projectDir back to the snapshot recorded for a run. */
  async function restoreSnapshot(runId: string) {
    await api.restoreSnapshot(runId);
    sidebar.clearPreview();
    await refreshContext();
    onRefreshSnapshot();
  }

  return (
    <ViewShell
      side={
        <div className="flex h-full min-h-0 flex-col">
          {/* Left header: project selector + settings button */}
          <div className="flex h-10 shrink-0 items-center gap-2 bg-muted/40 px-3">
            <div className="min-w-0 flex-1">
              <ProjectSelector
                projects={projects}
                value={projectDir}
                disabled={disabled || locked}
                onCreate={async (path, example) => {
                  await onCreateProject(path, example);
                }}
                onSelect={(path) => onSwitchProject(path)}
              />
            </div>
            <Tooltip label={settingsTab ? dict.settingsClose : dict.settingsToggle}>
              <Button
                size="icon"
                variant={settingsTab ? "secondary" : "ghost"}
                className="h-7 w-7 shrink-0"
                aria-label={dict.settingsToggle}
                disabled={disabled}
                onClick={() => onSettingsTabChange(settingsTab ? null : "project")}
              >
                <Settings2 className="size-3.5" />
              </Button>
            </Tooltip>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto scrollbar-hide">
            <ConversationSidePanel {...sidebar.panel} />
          </div>
          <SideFooter disabled={disabled} onOpenSystemSettings={() => onSettingsTabChange("system")} />
        </div>
      }
      main={
        settingsTab ? (
          <SettingsPanel
            snapshot={snapshot}
            tab={settingsTab}
            onClose={() => onSettingsTabChange(null)}
            disabled={disabled}
            hasProject={!!projectDir}
            capabilitiesRevision={capabilitiesRevision}
            onRefresh={onRefreshSnapshot}
            onSelectEngine={onSelectEngine}
            onPrepareEnvironment={onPrepareEnvironment}
          />
        ) : (
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="flex h-10 shrink-0 items-center justify-between gap-3 bg-muted/40 px-3">
              <div className="flex min-w-0 flex-1 items-baseline gap-2">
                <p className="truncate text-xs font-medium">
                  {active ? active.title : projectDir ? dict.noActiveTask : dict.noProject}
                </p>
                <p className="hidden shrink-0 truncate text-[10px] text-muted-foreground sm:block">
                  {projectDir
                    ? !snapshot?.selectedEngine
                      ? dict.engineNotSelected
                      : !snapshot.selfCheck?.passed
                        ? dict.environmentNotReady
                        : dict.sessionHealthy
                    : ""}
                </p>
              </div>
              <Tooltip label={currentTab ? dict.settingsClose : dict.toggleRightPanel}>
                <Button
                  size="icon"
                  variant={currentTab ? "secondary" : "ghost"}
                  className="h-7 w-7 shrink-0"
                  aria-label={dict.toggleRightPanel}
                  disabled={disabled}
                  onClick={() => onInspectorTabChange(currentTab ? null : "approvals")}
                >
                  <PanelRight className="size-3.5" />
                </Button>
              </Tooltip>
            </div>

            {/* Middle: messages scroll */}
            <div className="min-h-0 flex-1 overflow-y-auto scrollbar-hide px-6 pb-2 pt-4">
              <MessageList
                active={active}
                streaming={streaming}
                approvals={approvals}
                records={records}
                bottom={bottom}
                disabled={disabled}
                onDecide={(id, action) => void decide(id, action)}
              />
            </div>

            {/* Bottom: composer fixed */}
            <div className="shrink-0 bg-muted/40 px-6 py-2">
              {error && <ErrorNotice className="mb-2" message={error} onDismiss={clearError} />}
              <Composer
                projectDir={projectDir}
                capabilitiesRevision={capabilitiesRevision}
                draft={draft}
                locked={locked}
                hasApprovals={approvals.length > 0}
                onChange={setDraft}
                onSend={(skillIds) => void send(skillIds)}
                onImportFile={() => void importFile()}
              />
            </div>
          </div>
        )
      }
      inspector={
        settingsTab ? undefined : currentTab ? (
          <InspectorPanel
            tabs={TABS}
            tab={currentTab}
            onSelect={(key) => onInspectorTabChange(key)}
            approvals={approvals}
            onDecide={decide}
            lineage={{
              projectDir,
              refreshKey: `${active?.id ?? ""}:${runs[0]?.id ?? ""}`,
            }}
            runs={{
              list: runs,
              activeRunId,
              actionsDisabled: locked || workbench.busy !== null,
              onOpen: (runId) => {
                setActiveRunId(runId);
                onOpenRun(runId);
              },
              onClose: () => setActiveRunId(null),
              onRestore: restoreSnapshot,
              onTaskSaved: () => setTasksRevision((value) => value + 1),
            }}
            preview={{
              workbench,
              artifact: sidebar.preview,
              error: sidebar.previewError,
              loading: sidebar.previewLoading,
              diffArtifact: diffPreview,
              diffError,
              onToggle: sidebar.togglePreview,
              onClear: sidebar.clearPreview,
              onClearDiff: clearDiffPreview,
            }}
            review={{ onRetryAnalysis }}
          />
        ) : undefined
      }
    />
  );
}

function SideFooter({ disabled, onOpenSystemSettings }: { disabled: boolean; onOpenSystemSettings: () => void }) {
  const dict = useDictionary().conversation;
  const [open, setOpen] = useState(false);
  return (
    <div className="shrink-0 bg-muted/40">
      {open && (
        <div className="space-y-0.5 p-1">
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-start gap-2 text-xs"
            disabled
            title={dict.accountMenu}
          >
            <User className="size-3.5" />
            {dict.account}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-start gap-2 text-xs"
            disabled={disabled}
            onClick={() => {
              onOpenSystemSettings();
              setOpen(false);
            }}
          >
            <Settings2 className="size-3.5" />
            {dict.systemSettings}
          </Button>
        </div>
      )}
      <button
        type="button"
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-xs hover:bg-accent"
        onClick={() => setOpen((current) => !current)}
      >
        <span className="flex size-6 shrink-0 items-center justify-center rounded-full bg-secondary text-secondary-foreground">
          <User className="size-3.5" />
        </span>
        <span className="truncate text-foreground">{dict.localUser}</span>
      </button>
    </div>
  );
}
