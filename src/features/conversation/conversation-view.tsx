import { useEffect, useCallback, useState } from "react";
import {
  ChevronUp,
  Eye,
  GitBranch,
  Package,
  PanelRight,
  ShieldCheck,
  ClipboardList,
  Settings2,
  User,
} from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { RunDetail } from "@/features/run/run-detail";
import { TraceCard } from "@/features/run/trace-card";
import { SettingsPanel, type SettingsTab } from "@/features/settings/settings-panel";
import { useDataWorkbench } from "@/features/data/use-data-workbench";
import { ProjectSelector } from "@/features/conversation/project-selector";
import { ViewShell } from "@/features/shell/view-shell";
import { api, errorMessage, type SessionRef } from "@/lib/api";
import { formatBytes, formatTime } from "@/lib/labels";
import type {
  AppSnapshot,
  ArtifactPreview,
  DiffRecord,
  EngineKind,
  ExtractionBatchSummary,
  RepeatableTask,
  RunRecord,
  WorkspaceDataFile,
} from "@/lib/generated";

import { Composer } from "./composer";
import { ConversationSidePanel } from "./context-side-panel";
import { MessageList } from "./message-list";
import { useConversation } from "./use-conversation";

export function ConversationView({
  snapshot,
  workspace,
  projects,
  disabled,
  runs,
  inspectorTab,
  onInspectorTabChange,
  settingsTab,
  onSettingsTabChange,
  onOpenRun,
  onSwitchProject,
  onRefreshSnapshot,
  onSelectEngine,
  onPrepareEnvironment,
  onRunTask,
}: {
  snapshot: AppSnapshot | null;
  workspace: string | null;
  projects: string[];
  disabled: boolean;
  runs: RunRecord[];
  inspectorTab: string | null;
  onInspectorTabChange: (tab: string | null) => void;
  settingsTab: SettingsTab | null;
  onSettingsTabChange: (tab: SettingsTab | null) => void;
  onOpenRun: (runId: string) => void;
  onSwitchProject: (path: string) => void;
  onRefreshSnapshot: () => void;
  onSelectEngine: (kind: EngineKind) => void;
  onPrepareEnvironment: () => void;
  onRunTask: (task: RepeatableTask) => void;
}) {
  const {
    sessions,
    active,
    streaming,
    approvals,
    records,
    draft,
    setDraft,
    error,
    loading,
    dataFiles,
    policy,
    diffs,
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
    createSession,
    refreshContext,
    refresh: refreshSessions,
  } = useConversation({ workspace, disabled });

  const target: SessionRef | null = active
    ? { scope: active.scope, sessionId: active.id }
    : workspace
      ? { scope: "project" }
      : null;
  const workbench = useDataWorkbench(target ? { scope: target.scope, sessionId: target.sessionId } : undefined);
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);

  useEffect(() => {
    if (activeRunId && !runs.some((run) => run.id === activeRunId)) {
      setActiveRunId(null);
    }
  }, [activeRunId, runs]);
  const activeRun = runs.find((run) => run.id === activeRunId) ?? null;

  type InspectorTabKey = "approvals" | "artifacts" | "lineage" | "preview" | "runs";
  const currentTab = inspectorTab as InspectorTabKey | null;

  const switchToPreview = useCallback(() => onInspectorTabChange("preview"), [onInspectorTabChange]);
  const TABS: { key: InspectorTabKey; label: string; icon: React.ReactNode; count?: number }[] = [
    { key: "approvals", label: "审批", icon: <ShieldCheck className="size-4" />, count: approvals.length },
    { key: "artifacts", label: "产物", icon: <Package className="size-4" /> },
    { key: "lineage", label: "溯源", icon: <GitBranch className="size-4" /> },
    { key: "preview", label: "预览", icon: <Eye className="size-4" /> },
    { key: "runs", label: "运行", icon: <ClipboardList className="size-4" />, count: runs.length },
  ];

  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
  }, [active?.id]);

  async function togglePreview(path: string) {
    if (preview?.path === path) {
      setPreview(null);
      setPreviewError(null);
      return;
    }
    if (!target) {
      return;
    }
    setPreviewError(null);
    try {
      setPreview(await api.readArtifact(path, target));
    } catch (error) {
      setPreview(null);
      setPreviewError(errorMessage(error));
    }
  }

  /** Roll the workspace back to the snapshot recorded for a run. */
  async function restoreSnapshot(runId: string) {
    await api.restoreSnapshot(runId);
    setPreview(null);
    setPreviewError(null);
    await refreshContext();
    onRefreshSnapshot();
  }

  return (
    <ViewShell
      side={
        <div className="flex h-full min-h-0 flex-col">
          {/* Left header: project selector + settings button */}
          <div className="flex h-10 shrink-0 items-center gap-2 border-b px-3">
            <ProjectSelector
              projects={projects}
              value={workspace}
              disabled={disabled}
              onCreate={async (path) => {
                await api.createProject(path);
              }}
              onSelect={(path) => onSwitchProject(path)}
            />
            <Button
              size="icon"
              variant={settingsTab ? "secondary" : "ghost"}
              className="h-7 w-7 shrink-0"
              title={settingsTab ? "关闭设置" : "项目设置"}
              aria-label="项目设置"
              disabled={disabled}
              onClick={() => onSettingsTabChange(settingsTab ? null : "project")}
            >
              <Settings2 className="size-3.5" />
            </Button>
          </div>

          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto scrollbar-hide p-4">
            <ConversationSidePanel
              dataFiles={dataFiles}
              diffs={diffs}
              policy={policy}
              activeRun={activeRun}
              target={target}
              workspace={workspace}
              projects={projects}
              sessions={sessions}
              activeSessionId={active?.id ?? null}
              loading={loading}
              busy={locked || workbench.busy !== null}
              // Batch + SQL from workbench
              connections={workbench.connections}
              catalogs={workbench.catalogs}
              batches={workbench.batches}
              testResults={workbench.testResults}
              queryAttempt={workbench.queryAttempt}
              dataLoaded={workbench.loaded}
              onRefreshConnections={workbench.refreshConnections}
              onDiscoverOne={(id) => void workbench.discoverOne(id)}
              onTestConnection={(id) => void workbench.testConnection(id)}
              onExtractOne={(connectionId, resource) => void workbench.extractOne(connectionId, resource)}
              onRunTask={onRunTask}
              onRunQuery={workbench.runQuery}
              onPreviewBatch={(batch) => void workbench.previewTable(batch)}
              onPreviewQuery={() => {
                if (workbench.preview?.value) {
                  setPreview(workbench.preview.value);
                  onInspectorTabChange("preview");
                }
              }}
              // Existing
              onImport={() => void importFile()}
              onInsert={insertReference}
              onPreview={(path) => void togglePreview(path)}
              onPreviewDiff={(diffId) => void previewDiff(diffId)}
              onSwitchProject={onSwitchProject}
              onOpenSession={(session) => void openSession(session.id, session.scope)}
              onCreateSession={(scope) => {
                void (async () => {
                  await createSession(scope);
                })();
              }}
              onOpenSettings={() => onSettingsTabChange("project")}
              onRenameSession={(sessionId, title) => {
                void (async () => {
                  await api.renameSession(sessionId, title);
                  await refreshSessions();
                })();
              }}
              onToggleSessionPinned={(sessionId) => {
                void (async () => {
                  await api.toggleSessionPinned(sessionId);
                  await refreshSessions();
                })();
              }}
            />
          </div>
          <SideFooter
            disabled={disabled}
            onOpenSystemSettings={() => onSettingsTabChange("system")}
            onOpenProjectSettings={() => onSettingsTabChange("project")}
          />
        </div>
      }
      main={
        settingsTab ? (
          <SettingsPanel
            snapshot={snapshot}
            tab={settingsTab}
            onClose={() => onSettingsTabChange(null)}
            disabled={disabled}
            hasWorkspace={!!workspace}
            onRefresh={onRefreshSnapshot}
            onSelectEngine={onSelectEngine}
            onPrepareEnvironment={onPrepareEnvironment}
          />
        ) : (
          <div className="flex min-h-0 flex-1 flex-col">
            {/* Top: workspace hint + inspector toggle */}
            <div className="flex h-10 shrink-0 items-center justify-between gap-3 border-b px-3">
              <p className="truncate text-[11px] text-muted-foreground">
                {workspace
                  ? !snapshot?.selectedEngine
                    ? "尚未选择容器引擎：请在系统设置里选择引擎并完成环境自检，否则任务无法执行。"
                    : !snapshot.selfCheck?.passed
                      ? "执行环境尚未通过自检：请在系统设置里完成准备，否则任务无法执行。"
                      : "会话运行在当前项目下；上下文只上送工作区元数据与白名单样本，模型请求与会话都会经过审批卡片。"
                  : "请先在项目设置（左栏顶部齿轮图标）里创建或选择一个项目，再开始会话。"}
              </p>
              <Button
                size="icon"
                variant={currentTab ? "secondary" : "ghost"}
                className="h-7 w-7 shrink-0"
                title={currentTab ? "收起右面板" : "展开右面板"}
                aria-label="展开右面板"
                disabled={disabled}
                onClick={() => onInspectorTabChange(currentTab ? null : "approvals")}
              >
                <PanelRight className="size-3.5" />
              </Button>
            </div>

            {/* Middle: messages scroll */}
            <div className="min-h-0 flex-1 overflow-y-auto px-6 py-4">
              {error && (
                <div className="mb-3 rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                  {error}
                </div>
              )}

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
            <div className="shrink-0 border-t bg-background/40 px-6 py-3">
              <Composer
                draft={draft}
                locked={locked}
                hasApprovals={approvals.length > 0}
                onChange={setDraft}
                onSend={() => void send()}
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
            dataFiles={dataFiles}
            workbench={workbench}
            diffs={diffs}
            preview={preview}
            previewError={previewError}
            diffPreview={diffPreview}
            diffError={diffError}
            runs={runs}
            activeRunId={activeRunId}
            onOpenRun={(runId) => {
              setActiveRunId(runId);
              onOpenRun(runId);
            }}
            onCloseRun={() => setActiveRunId(null)}
            onDecide={decide}
            runActionsDisabled={locked || workbench.busy !== null}
            onRestore={restoreSnapshot}
            workspace={workspace}
            traceRefreshKey={`${active?.id ?? ""}:${runs[0]?.id ?? ""}`}
            onTogglePreview={togglePreview}
            onPreviewBatch={(batch) => {
              void workbench.previewTable(batch);
              switchToPreview();
            }}
            onPreviewQuery={() => {
              if (workbench.preview?.value) {
                setPreview(workbench.preview.value);
                switchToPreview();
              }
            }}
            onPreviewDiff={(id) => {
              void previewDiff(id);
              switchToPreview();
            }}
            onClearPreview={() => {
              setPreview(null);
              setPreviewError(null);
            }}
            onClearDiff={clearDiffPreview}
          />
        ) : undefined
      }
    />
  );
}

type InspectorTabKey = "approvals" | "artifacts" | "lineage" | "preview" | "runs";

function SideFooter({
  disabled,
  onOpenSystemSettings,
  onOpenProjectSettings,
}: {
  disabled: boolean;
  onOpenSystemSettings: () => void;
  onOpenProjectSettings: () => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="shrink-0 border-t">
      {open && (
        <div className="border-b p-1">
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-start gap-2 text-xs"
            disabled
            title="账户管理预留"
          >
            <User className="size-3.5" />
            账户
          </Button>
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-start gap-2 text-xs"
            disabled={disabled}
            onClick={() => {
              onOpenProjectSettings();
              setOpen(false);
            }}
          >
            <Settings2 className="size-3.5" />
            项目设置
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
            系统设置
          </Button>
        </div>
      )}
      <button
        type="button"
        className="flex w-full items-center justify-between gap-2 px-3 py-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
        onClick={() => setOpen((current) => !current)}
      >
        <span>设置</span>
        <ChevronUp className={`size-3 transition-transform ${open ? "" : "rotate-180"}`} />
      </button>
    </div>
  );
}

function InspectorPanel({
  tabs,
  tab,
  onSelect,
  approvals,
  dataFiles,
  workbench,
  diffs,
  preview,
  previewError,
  diffPreview,
  diffError,
  runs,
  activeRunId,
  onOpenRun,
  onCloseRun,
  onDecide,
  runActionsDisabled,
  onRestore,
  workspace,
  traceRefreshKey,
  onTogglePreview,
  onPreviewBatch,
  onPreviewQuery,
  onPreviewDiff,
  onClearPreview,
  onClearDiff,
}: {
  tabs: { key: InspectorTabKey; label: string; icon: React.ReactNode; count?: number }[];
  tab: InspectorTabKey;
  onSelect: (key: InspectorTabKey) => void;
  approvals: { id: string; tool: string; summary: string }[];
  dataFiles: WorkspaceDataFile[] | null;
  workbench: ReturnType<typeof useDataWorkbench>;
  diffs: DiffRecord[];
  preview: ArtifactPreview | null;
  previewError: string | null;
  diffPreview: ArtifactPreview | null;
  diffError: string | null;
  runs: RunRecord[];
  activeRunId: string | null;
  onOpenRun: (runId: string) => void;
  onCloseRun: () => void;
  onDecide: (id: string, action: "allowOnce" | "deny") => Promise<void>;
  runActionsDisabled: boolean;
  onRestore: (runId: string) => Promise<void>;
  workspace: string | null;
  traceRefreshKey: string;
  onTogglePreview: (path: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
  onPreviewQuery: () => void;
  onPreviewDiff: (id: string) => void;
  onClearPreview: () => void;
  onClearDiff: () => void;
}) {
  const activeRun = runs.find((run) => run.id === activeRunId) ?? null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-10 shrink-0 items-center gap-1 border-b px-2">
        {tabs.map((t) => (
          <Button
            key={t.key}
            size="sm"
            variant={tab === t.key ? "secondary" : "ghost"}
            className="h-7 gap-1 text-xs"
            onClick={() => onSelect(t.key)}
          >
            {t.icon}
            {t.label}
            {t.count !== undefined && t.count > 0 && (
              <Badge variant="outline" className="h-5 px-1 text-[10px] tabular-nums">
                {t.count > 99 ? "99+" : t.count}
              </Badge>
            )}
          </Button>
        ))}
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        {tab === "approvals" ? (
          approvals.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
              暂无待审批的工具调用。agent 运行需要批准时会出现在这里。
            </p>
          ) : (
            <div className="space-y-2 text-xs">
              {approvals.map((approval) => (
                <div key={approval.id} className="rounded-md border p-2">
                  <p className="font-mono">{approval.tool}</p>
                  <p className="mt-1 text-muted-foreground">{approval.summary}</p>
                  <div className="mt-2 flex gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 text-xs"
                      onClick={() => void onDecide(approval.id, "allowOnce")}
                    >
                      允许一次
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 text-xs"
                      onClick={() => void onDecide(approval.id, "deny")}
                    >
                      拒绝
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )
        ) : tab === "artifacts" ? (
          <div className="space-y-2 text-xs">
            {dataFiles && dataFiles.length > 0 && (
              <section className="space-y-1">
                <p className="text-[10px] text-muted-foreground">工作区文件</p>
                {dataFiles.slice(0, 8).map((file) => (
                  <button
                    key={file.path}
                    type="button"
                    className="w-full rounded-md px-2 py-1 text-left hover:bg-accent"
                    onClick={() => onTogglePreview(file.path)}
                  >
                    <span className="block break-all font-mono">{file.path}</span>
                    <span className="block text-[10px] text-muted-foreground">
                      {formatBytes(file.bytes)} · {formatTime(file.modifiedAt)}
                    </span>
                  </button>
                ))}
              </section>
            )}
            {workbench.batches.length > 0 && (
              <section className="space-y-1">
                <p className="text-[10px] text-muted-foreground">批次</p>
                {workbench.batches.slice(0, 6).map((batch) => (
                  <button
                    key={batch.extractionId}
                    type="button"
                    className="w-full rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
                    disabled={batch.status !== "committed"}
                    onClick={() => onPreviewBatch(batch)}
                  >
                    <span className="block break-all font-mono">{batch.resource}</span>
                    <span className="block text-[10px] text-muted-foreground">
                      {batch.rowCount.toLocaleString("zh-CN")} 行
                    </span>
                  </button>
                ))}
              </section>
            )}
            {workbench.queryAttempt && (
              <section className="space-y-1">
                <p className="text-[10px] text-muted-foreground">最近查询</p>
                <button
                  type="button"
                  className="w-full rounded-md px-2 py-1 text-left hover:bg-accent"
                  onClick={onPreviewQuery}
                >
                  <span className="block break-all font-mono">{workbench.queryAttempt.record.queryId}</span>
                  <span className="block text-[10px] text-muted-foreground">
                    {workbench.queryAttempt.record.status === "succeeded"
                      ? `${workbench.queryAttempt.record.rowCount?.toLocaleString("zh-CN") ?? "?"} 行`
                      : (workbench.queryAttempt.record.errorCode ?? "失败")}
                  </span>
                </button>
              </section>
            )}
            {diffs.length > 0 && (
              <section className="space-y-1">
                <p className="text-[10px] text-muted-foreground">对比结果</p>
                {diffs.slice(0, 6).map((diff) => (
                  <button
                    key={diff.diffId}
                    type="button"
                    className="w-full rounded-md px-2 py-1 text-left hover:bg-accent"
                    onClick={() => onPreviewDiff(diff.diffId)}
                  >
                    <span className="block break-all font-mono text-[11px]">{diff.diffId}</span>
                    <span className="block text-[10px] text-muted-foreground">
                      {diff.counts
                        ? `+${diff.counts.added} −${diff.counts.removed} ~${diff.counts.changed}`
                        : diff.status}
                    </span>
                  </button>
                ))}
              </section>
            )}
            {(!dataFiles || dataFiles.length === 0) &&
              workbench.batches.length === 0 &&
              !workbench.queryAttempt &&
              diffs.length === 0 && (
                <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
                  还没有可查看的产物。运行 agent、抽批次、跑查询或做对比后，结果会出现在这里。
                </p>
              )}
          </div>
        ) : tab === "lineage" ? (
          <TraceCard workspace={workspace} refreshKey={traceRefreshKey} />
        ) : tab === "runs" ? (
          activeRun ? (
            <RunDetail
              run={activeRun}
              disabled={runActionsDisabled}
              onBack={onCloseRun}
              onRestore={onRestore}
              onPreview={onTogglePreview}
            />
          ) : runs.length === 0 ? (
            <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
              还没有命令执行记录。agent 或手动跑的命令会出现在这里。
            </p>
          ) : (
            <div className="space-y-1 text-xs">
              {runs.map((run) => {
                const success = run.exitCode === 0 && !run.timedOut;
                return (
                  <button
                    key={run.id}
                    type="button"
                    className={`w-full rounded-md border p-2 text-left hover:bg-accent ${
                      activeRunId === run.id ? "border-primary bg-accent" : ""
                    }`}
                    onClick={() => onOpenRun(run.id)}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span
                        className={`shrink-0 text-[10px] font-semibold ${success ? "text-success" : "text-destructive"}`}
                      >
                        {run.exitCode === null ? "运行中" : run.timedOut ? "超时" : `退出码 ${run.exitCode}`}
                      </span>
                      <span className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
                        {run.taskId ? <span className="rounded bg-muted px-1 py-0.5 text-[9px]">任务重跑</span> : null}
                        {run.durationMs.toLocaleString("zh-CN")} ms · {run.engine}
                      </span>
                    </div>
                    <p className="mt-1 break-all font-mono text-[11px]">{run.command}</p>
                    <p className="mt-0.5 truncate text-[10px] text-muted-foreground">{run.workingDirectory}</p>
                  </button>
                );
              })}
            </div>
          )
        ) : diffPreview ? (
          <ArtifactPreviewPanel preview={diffPreview} onClose={onClearDiff} />
        ) : preview ? (
          <ArtifactPreviewPanel preview={preview} onClose={onClearPreview} />
        ) : workbench.preview ? (
          <ArtifactPreviewPanel preview={workbench.preview.value} onClose={() => void workbench.closePreview()} />
        ) : diffError ? (
          <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
            <p className="break-all">{diffError}</p>
            <Button size="sm" variant="ghost" onClick={onClearDiff}>
              关闭
            </Button>
          </div>
        ) : previewError ? (
          <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive">
            <p className="break-all">{previewError}</p>
            <Button size="sm" variant="ghost" onClick={onClearPreview}>
              关闭
            </Button>
          </div>
        ) : (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            点击文件、批次、查询或 Diff 结果来预览表格内容。
          </p>
        )}
      </div>
    </div>
  );
}
