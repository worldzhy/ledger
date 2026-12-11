import { useEffect, useState } from "react";
import { Eye, ClipboardList, PanelRight, Settings2, User } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Tooltip } from "@/components/ui/tooltip";
import { ProjectSettings } from "@/features/settings/project-settings";
import { SYSTEM_SECTION_ICONS, SystemSettings } from "@/features/settings/system-settings";
import { InspectorPanel, type InspectorTab, type InspectorTabKey } from "@/features/inspector/inspector-panel";
import { ProjectSelector } from "@/features/conversation/project-selector";
import { ViewShell } from "@/features/shell/view-shell";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import type { RunComparison } from "@/features/run/run-diff-panel";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { TaskDto } from "@/lib/bindings";
import type { AppSnapshot, ConversationSession, DatasetRef, EngineKind } from "@/lib/generated";

import { Composer } from "./composer";
import { MessageList } from "./message-list";
import { ConversationSidePanel } from "./sidebar";
import { TaskCreateCard } from "./task-create-card";
import { useConversation } from "./use-conversation";
import { useConversationSidebar } from "./sidebar/use-conversation-sidebar";

export type SystemSection = "general" | "endpoints" | "capabilities" | "environment" | "snapshot" | "account";

export type SettingsState = "project" | SystemSection | null;

export function ConversationView({
  name,
  email,
  snapshot,
  projectDir,
  projects,
  disabled,
  inspectorTab,
  onInspectorTabChange,
  settingsState,
  onSettingsStateChange,
  onSwitchProject,
  onCreateProject,
  onRemoveProject,
  onSetProjectsRoot,
  onReloadSnapshot,
  onRefreshSnapshot,
  onSelectEngine,
  onPrepareEnvironment,
}: {
  name: string | null;
  email: string | null;
  snapshot: AppSnapshot | null;
  projectDir: string | null;
  projects: string[];
  disabled: boolean;
  inspectorTab: string | null;
  onInspectorTabChange: (tab: string | null) => void;
  settingsState: SettingsState;
  onSettingsStateChange: (state: SettingsState) => void;
  onSwitchProject: (path: string) => void;
  onCreateProject: (name: string, example?: string) => Promise<string | null>;
  onRemoveProject: (path: string) => Promise<string | null>;
  onSetProjectsRoot: (path: string) => void;
  onReloadSnapshot: () => void;
  onRefreshSnapshot: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepareEnvironment: () => Promise<string | null>;
}) {
  const [tasksRevision, setTasksRevision] = useState(0);
  const [creatingInSession, setCreatingInSession] = useState<ConversationSession | null>(null);
  const [createError, setCreateError] = useState<string | null>(null);

  const {
    active,
    streaming,
    approvals,
    records,
    capabilitiesRevision,
    draft,
    setDraft,
    referenceInsertionRevision,
    error,
    clearError,
    restoreCardOpen,
    closeRestoreCard,
    importedFiles,
    generatedFiles,
    diffs,
    runDiff,
    previewDiff,
    diffPreview,
    clearDiffPreview,
    diffError,
    bottom,
    locked,
    openSession,
    send,
    decide,
    importFile,
    insertReference,
  } = useConversation({
    projectDir,
    disabled,
    onTurnEnd: onReloadSnapshot,
    onTasksChanged: () => setTasksRevision((current) => current + 1),
    onDagChanged: (updatedTaskId) =>
      setScriptSelection((current) =>
        current?.kind === "declared" && current.taskId === updatedTaskId ? null : current,
      ),
  });

  const [taskId, setTaskId] = useState<string | null>(null);
  const [taskRunId, setTaskRunId] = useState<string | null>(null);
  const [taskOpenRevision, setTaskOpenRevision] = useState(0);
  const [scriptSelection, setScriptSelection] = useState<ScriptSelection | null>(null);
  const [runComparison, setRunComparison] = useState<RunComparison | null>(null);
  const [sessionTaskName, setSessionTaskName] = useState<string | null>(null);

  useEffect(() => {
    setRunComparison(null);
  }, [projectDir]);

  useEffect(() => {
    const sessionId = active?.id ?? null;
    if (!projectDir || !sessionId) {
      setSessionTaskName(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const tasks = await api.listTasks();
        if (!cancelled) setSessionTaskName(taskNameForSession(tasks, sessionId));
      } catch {
        if (!cancelled) setSessionTaskName(null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [active?.id, projectDir, tasksRevision]);

  useEffect(() => {
    if (settingsState === null || settingsState === "project") return;
    function handleClickOutside(event: MouseEvent) {
      if (event.target instanceof Element && event.target.closest("[data-system-settings]")) return;
      onSettingsStateChange(null);
    }
    document.addEventListener("click", handleClickOutside, true);
    return () => document.removeEventListener("click", handleClickOutside, true);
  }, [settingsState, onSettingsStateChange]);

  const sidebar = useConversationSidebar({
    projectDir,
    locked,
    loading: false,
    importedFiles,
    generatedFiles,
    diffs,
    tasksRevision,
    selectedTaskId: taskId,
    importFile,
    insertReference,
    previewDiff,
    onPreviewDataset: previewDataset,
    onNewTask: () => {
      void (async () => {
        setCreateError(null);
        try {
          const session = await api.createSession();
          setCreatingInSession(session);
        } catch (caught) {
          setCreateError(errorMessage(caught));
        }
      })();
    },
    onOpenTask: (taskId) => {
      setTaskId(taskId);
      setTaskRunId(null);
      setRunComparison(null);
      setTaskOpenRevision((current) => current + 1);
      onInspectorTabChange("task");
    },
    onOpenSettings: () => onSettingsStateChange("project"),
    onInspectorTab: onInspectorTabChange,
    onOpenScript: openScript,
    onClearScriptSelection: () => setScriptSelection(null),
    onClearRunComparison: () => setRunComparison(null),
  });
  const { workbench } = sidebar;

  function openScript(selection: ScriptSelection) {
    setRunComparison(null);
    setScriptSelection(selection);
    onInspectorTabChange("preview");
  }

  function compareRuns(comparison: RunComparison) {
    setScriptSelection(null);
    setRunComparison(comparison);
    sidebar.clearPreview();
    workbench.clearPreview();
    clearDiffPreview();
    onInspectorTabChange("preview");
  }

  function previewDataset(dataset: DatasetRef) {
    setRunComparison(null);
    setScriptSelection(null);
    sidebar.clearPreview();
    clearDiffPreview();
    onInspectorTabChange("preview");
    void workbench.previewDataset(dataset);
  }

  const currentTab = inspectorTab as InspectorTabKey | null;
  const dict = useDictionary().conversation;

  const TABS: InspectorTab[] = [
    { key: "task", label: dict.tabs.task, icon: <ClipboardList className="size-4" /> },
    { key: "preview", label: dict.tabs.preview, icon: <Eye className="size-4" /> },
  ];

  const settingsOpen = settingsState !== null;
  const hasProject = !!projectDir;
  const headerTitle = sessionTaskName ?? active?.title ?? null;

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
                onCreate={async (name, example) => {
                  const failure = await onCreateProject(name, example);
                  if (failure === null) {
                    setTasksRevision((current) => current + 1);
                  }
                }}
                onRemove={onRemoveProject}
                onSelect={(path) => onSwitchProject(path)}
              />
            </div>
            <Tooltip label={settingsState === "project" ? dict.settingsClose : dict.settingsToggle}>
              <Button
                size="icon"
                variant={settingsState === "project" ? "secondary" : "ghost"}
                className="h-7 w-7 shrink-0"
                aria-label={dict.settingsToggle}
                disabled={disabled}
                onClick={() => onSettingsStateChange(settingsState === "project" ? null : "project")}
              >
                <Settings2 className="size-3.5" />
              </Button>
            </Tooltip>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto scrollbar-hide">
            <ConversationSidePanel {...sidebar.panel} />
          </div>
          <SideFooter
            disabled={disabled}
            name={name}
            email={email}
            activeSection={settingsState === "project" ? null : settingsState}
            onSelectSection={(section) => onSettingsStateChange(section)}
          />
        </div>
      }
      main={
        settingsOpen ? (
          settingsState === "project" ? (
            <ProjectSettings
              disabled={disabled}
              hasProject={hasProject}
              capabilitiesRevision={capabilitiesRevision}
              onClose={() => onSettingsStateChange(null)}
            />
          ) : (
            <div className="contents" data-system-settings>
              <SystemSettings
                section={settingsState}
                snapshot={snapshot}
                disabled={disabled}
                capabilitiesRevision={capabilitiesRevision}
                onRefresh={onRefreshSnapshot}
                onSelectEngine={onSelectEngine}
                onSetProjectsRoot={onSetProjectsRoot}
                onPrepareEnvironment={onPrepareEnvironment}
                onClose={() => onSettingsStateChange(null)}
              />
            </div>
          )
        ) : (
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="flex h-10 shrink-0 items-center justify-between gap-3 bg-muted/40 px-3">
              <div className="flex min-w-0 flex-1 items-baseline gap-2">
                <p className="truncate text-xs font-medium" title={headerTitle ?? undefined}>
                  {headerTitle}
                </p>
                <p className="hidden shrink-0 truncate text-[10px] text-muted-foreground sm:block">
                  {projectDir
                    ? !snapshot?.selectedEngine
                      ? dict.engineNotSelected
                      : !snapshot.selfCheck?.passed
                        ? dict.environmentNotReady
                        : ""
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
                  onClick={() => onInspectorTabChange(currentTab ? null : "task")}
                >
                  <PanelRight className="size-3.5" />
                </Button>
              </Tooltip>
            </div>

            {(createError || error) && (
              <div className="shrink-0 space-y-2 px-6 pt-4">
                {createError && <ErrorNotice message={createError} onDismiss={() => setCreateError(null)} />}
                {error && <ErrorNotice message={error} onDismiss={clearError} />}
              </div>
            )}

            {/* Middle: messages scroll */}
            <div className="min-h-0 flex-1 overflow-y-auto scrollbar-hide px-6 pb-2 pt-4">
              {creatingInSession ? (
                <TaskCreateCard
                  session={creatingInSession}
                  onCreated={() => {
                    setTasksRevision((current) => current + 1);
                    setCreatingInSession(null);
                    void openSession(creatingInSession.id);
                  }}
                />
              ) : (
                <MessageList
                  active={active}
                  streaming={streaming}
                  approvals={approvals}
                  records={records}
                  bottom={bottom}
                  disabled={disabled}
                  restoreCardOpen={restoreCardOpen}
                  onCloseRestoreCard={closeRestoreCard}
                  onDecide={(id, action) => void decide(id, action)}
                  onOpenScript={openScript}
                />
              )}
            </div>

            {/* Bottom: composer fixed */}
            <div className="shrink-0 bg-muted/40 px-6 py-2">
              <Composer
                projectDir={projectDir}
                capabilitiesRevision={capabilitiesRevision}
                draft={draft}
                importedFiles={importedFiles}
                referenceInsertionRevision={referenceInsertionRevision}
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
        settingsOpen || !projectDir ? undefined : currentTab ? (
          <InspectorPanel
            tabs={TABS}
            tab={currentTab}
            onSelect={(key) => onInspectorTabChange(key)}
            onOpenScript={openScript}
            onPreviewDataset={previewDataset}
            actionsDisabled={locked || workbench.busy !== null}
            task={{
              taskId,
              runId: taskRunId,
              tasksRevision,
              openRevision: taskOpenRevision,
              onSelectTask: setTaskId,
              onSelectRun: setTaskRunId,
              onCompareRuns: compareRuns,
              onTasksChanged: () => setTasksRevision((current) => current + 1),
            }}
            preview={{
              workbench,
              script: scriptSelection,
              runComparison,
              runDiff,
              artifact: sidebar.preview,
              error: sidebar.previewError,
              loading: sidebar.previewLoading,
              diffArtifact: diffPreview,
              diffError,
              onToggle: sidebar.togglePreview,
              onClear: sidebar.clearPreview,
              onClearDiff: clearDiffPreview,
            }}
          />
        ) : undefined
      }
    />
  );
}

/** Session provenance is stored as raw JSON, so unparsable rows are skipped. */
function taskNameForSession(tasks: TaskDto[], sessionId: string): string | null {
  for (const task of tasks) {
    if (!task.provenance) continue;
    try {
      const provenance = JSON.parse(task.provenance) as { sessionId?: unknown };
      if (provenance.sessionId === sessionId) return task.name;
    } catch {
      continue;
    }
  }
  return null;
}

const SYSTEM_SECTION_ORDER: SystemSection[] = [
  "general",
  "endpoints",
  "capabilities",
  "environment",
  "snapshot",
  "account",
];

export function SideFooter({
  disabled,
  name,
  email,
  activeSection,
  onSelectSection,
}: {
  disabled: boolean;
  name: string | null;
  email: string | null;
  activeSection: SystemSection | null;
  onSelectSection: (section: SystemSection) => void;
}) {
  const dict = useDictionary();
  const [open, setOpen] = useState(false);
  const settingsCopy = dict.settings;
  const sections = [...SYSTEM_SECTION_ORDER].sort((left, right) =>
    settingsCopy.tabs.system[left].localeCompare(settingsCopy.tabs.system[right]),
  );

  return (
    <div className="shrink-0 bg-muted/40">
      {open && (
        <div className="space-y-0.5 p-1">
          <p className="whitespace-nowrap px-2 pb-1 pt-1 text-xs font-medium text-muted-foreground">
            {dict.conversation.systemSettings}
          </p>
          {sections.map((section) => {
            const label = settingsCopy.tabs.system[section];
            const active = activeSection === section;
            const SectionIcon = SYSTEM_SECTION_ICONS[section];
            return (
              <Button
                key={section}
                variant={active ? "secondary" : "ghost"}
                size="sm"
                className="w-full justify-start gap-2 text-xs"
                disabled={disabled}
                onClick={() => {
                  onSelectSection(section);
                  setOpen(false);
                }}
              >
                <SectionIcon className="size-3.5" />
                {label}
              </Button>
            );
          })}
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
        <span className="min-w-0 flex-1">
          <span className="block truncate text-foreground" title={name ?? email ?? undefined}>
            {name ?? email ?? dict.conversation.account}
          </span>
          {name && email && (
            <span className="block truncate text-[11px] text-muted-foreground" title={email}>
              {email}
            </span>
          )}
        </span>
      </button>
    </div>
  );
}
