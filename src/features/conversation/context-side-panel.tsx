import { useState, type ReactNode } from "react";

import {
  Archive,
  CheckCircle2,
  ChevronRight,
  Database,
  FolderOpen,
  Globe,
  MoreVertical,
  Pencil,
  Pin,
  PinOff,
  Plus,
  XCircle,
} from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Textarea } from "@/components/ui/textarea";
import { TasksCard } from "@/features/run/tasks-card";
import type { SessionRef } from "@/lib/api";
import type {
  Connection,
  ConversationSummary,
  DiffRecord,
  ExtractionBatchSummary,
  QueryAttempt,
  QueryInput,
  ProjectPolicy,
  RepeatableTask,
  RunRecord,
  SessionScope,
  WorkspaceDataFile,
} from "@/lib/generated";
import { formatBytes, formatTime } from "@/lib/labels";

type CatalogMap = Record<
  string,
  {
    catalog: { resources: { resource: string; rowEstimate?: number }[] } | null;
    batches: ExtractionBatchSummary[];
    loading: boolean;
    loaded: boolean;
    error: string | null;
  }
>;
type TestMap = Record<string, { ok: boolean; detail: string } | undefined>;

type Props = {
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  policy: ProjectPolicy | null;
  activeRun: RunRecord | null;
  target: SessionRef | null;
  workspace: string | null;
  projects: string[];
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  loading: boolean;
  busy: boolean;
  connections: Connection[];
  catalogs: CatalogMap;
  batches: ExtractionBatchSummary[];
  queryAttempt: QueryAttempt | null;
  testResults: TestMap;
  dataLoaded: boolean;
  onRefreshConnections: () => void;
  onDiscoverOne: (connectionId: string) => void;
  onTestConnection: (connectionId: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onRunQuery: (sql: string, inputs: QueryInput[]) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
  onPreviewQuery: () => void;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string) => void;
  onPreviewDiff: (diffId: string) => void;
  onRunTask: (task: RepeatableTask) => void;
  tasksRevision: number;
  onSwitchProject: (path: string) => void;
  onOpenSession: (session: ConversationSummary) => void;
  onCreateSession: (scope: SessionScope) => void;
  onOpenSettings: () => void;
  onRenameSession: (sessionId: string, title: string) => void;
  onToggleSessionPinned: (sessionId: string) => void;
};

export function ConversationSidePanel(props: Props) {
  const locked = props.busy || props.loading;

  return (
    <div className="space-y-2">
      {props.target ? (
        <>
          <Section
            title="会话"
            defaultOpen
            action={
              <Button
                size="sm"
                variant="ghost"
                className="h-6 px-2 text-[11px]"
                disabled={locked || !props.workspace}
                onClick={() => props.onCreateSession("project")}
              >
                <Plus className="size-3" />
                新建
              </Button>
            }
          >
            <SessionList
              sessions={props.sessions}
              activeSessionId={props.activeSessionId}
              loading={props.loading}
              busy={locked}
              onOpenSession={props.onOpenSession}
              onRename={props.onRenameSession}
              onTogglePinned={props.onToggleSessionPinned}
            />
          </Section>

          <Section title="数据源" defaultOpen>
            <DataSources
              dataFiles={props.dataFiles}
              diffs={props.diffs}
              connections={props.connections}
              catalogs={props.catalogs}
              batches={props.batches}
              testResults={props.testResults}
              busy={locked}
              onImport={props.onImport}
              onInsert={props.onInsert}
              onPreview={props.onPreview}
              onPreviewDiff={props.onPreviewDiff}
              onRefreshConnections={props.onRefreshConnections}
              onDiscoverOne={props.onDiscoverOne}
              onTestConnection={props.onTestConnection}
              onExtractOne={props.onExtractOne}
              onPreviewBatch={props.onPreviewBatch}
              onOpenSettings={props.onOpenSettings}
            />
          </Section>

          <Section title="SQL 查询">
            <SqlSection
              batches={props.batches}
              queryAttempt={props.queryAttempt}
              busy={locked}
              onRunQuery={props.onRunQuery}
              onPreviewQuery={props.onPreviewQuery}
            />
          </Section>

          <Section title="规则">
            <Rules policy={props.policy} />
          </Section>

          <Section title="任务">
            <TasksCard
              record={props.activeRun}
              workspace={props.workspace}
              disabled={props.busy}
              refreshKey={props.tasksRevision}
              onRun={props.onRunTask}
            />
          </Section>
        </>
      ) : (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">新建或选择会话后，这里显示数据源、规则与任务。</p>
      )}
    </div>
  );
}

function SessionList({
  sessions,
  activeSessionId,
  loading,
  busy,
  onOpenSession,
  onRename,
  onTogglePinned,
}: {
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  loading: boolean;
  busy: boolean;
  onOpenSession: (session: ConversationSummary) => void;
  onRename: (sessionId: string, title: string) => void;
  onTogglePinned: (sessionId: string) => void;
}) {
  if (loading) return <p className="text-[11px] text-muted-foreground">正在读取会话…</p>;
  if (sessions.length === 0) {
    return <p className="px-2 py-1 text-[11px] text-muted-foreground">还没有会话，点击上方"新建"开始。</p>;
  }

  const pinned = sessions.filter((s) => s.pinned);
  const unpinned = sessions.filter((s) => !s.pinned);

  return (
    <div className="space-y-2">
      {pinned.length > 0 && (
        <div className="space-y-0.5">
          <p className="px-2 py-0.5 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/70">置顶</p>
          {pinned.map((session) => (
            <SessionRow
              key={session.id}
              session={session}
              active={activeSessionId === session.id}
              busy={busy}
              onOpen={() => onOpenSession(session)}
              onRename={(title) => onRename(session.id, title)}
              onTogglePinned={() => onTogglePinned(session.id)}
            />
          ))}
        </div>
      )}
      {unpinned.length > 0 && (
        <div className="space-y-0.5">
          {pinned.length > 0 && (
            <p className="px-2 py-0.5 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/70">
              最近
            </p>
          )}
          {unpinned.map((session) => (
            <SessionRow
              key={session.id}
              session={session}
              active={activeSessionId === session.id}
              busy={busy}
              onOpen={() => onOpenSession(session)}
              onRename={(title) => onRename(session.id, title)}
              onTogglePinned={() => onTogglePinned(session.id)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function SessionRow({
  session,
  active,
  busy,
  onOpen,
  onRename,
  onTogglePinned,
}: {
  session: ConversationSummary;
  active: boolean;
  busy: boolean;
  onOpen: () => void;
  onRename: (title: string) => void;
  onTogglePinned: () => void;
}) {
  const [menuOpen, setMenuOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(session.title);

  function startRename() {
    setDraft(session.title);
    setMenuOpen(false);
    setEditing(true);
  }

  function commitRename() {
    const trimmed = draft.trim();
    if (trimmed && trimmed !== session.title) {
      onRename(trimmed);
    }
    setEditing(false);
  }

  return (
    <div
      className={`relative group flex items-center gap-1 rounded-md px-2 py-1 text-left hover:bg-accent ${active ? "bg-accent" : ""}`}
    >
      <button type="button" className="min-w-0 flex-1" onClick={onOpen}>
        {editing ? (
          <input
            autoFocus
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={commitRename}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitRename();
              if (e.key === "Escape") setEditing(false);
            }}
            className="h-6 w-full rounded border border-input bg-background px-1 text-[11px] focus:outline-none focus:ring-1 focus:ring-ring"
            onClick={(e) => e.stopPropagation()}
          />
        ) : (
          <>
            <div className="flex items-center gap-1">
              {session.pinned && <Pin className="size-2.5 shrink-0 text-muted-foreground" />}
              <span className="block truncate text-[11px]">{session.title || "(空会话)"}</span>
            </div>
          </>
        )}
      </button>

      {!editing && (
        <button
          type="button"
          title="会话操作"
          aria-label="会话操作"
          disabled={busy}
          onClick={(e) => {
            e.stopPropagation();
            setMenuOpen((current) => !current);
          }}
          className={`h-6 w-6 shrink-0 rounded p-1 text-muted-foreground hover:bg-accent-foreground/10 hover:text-foreground ${menuOpen ? "bg-accent-foreground/10 text-foreground" : "opacity-0 group-hover:opacity-100"}`}
        >
          <MoreVertical className="size-4" />
        </button>
      )}

      {menuOpen && (
        <SessionRowMenu
          pinned={session.pinned}
          onClose={() => setMenuOpen(false)}
          onRename={startRename}
          onTogglePinned={onTogglePinned}
        />
      )}
    </div>
  );
}

type SessionRowMenuProps = {
  pinned: boolean;
  onClose: () => void;
  onRename: () => void;
  onTogglePinned: () => void;
};

function SessionRowMenu({ pinned, onClose, onRename, onTogglePinned }: SessionRowMenuProps) {
  return (
    <div className="absolute right-1 top-full z-50 mt-1 w-36 rounded-md border bg-popover p-0.5 shadow-md" role="menu">
      <button
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-[11px] hover:bg-accent"
        onClick={() => {
          onClose();
          onRename();
        }}
      >
        <Pencil className="size-3" />
        重命名
      </button>
      <button
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-[11px] hover:bg-accent"
        onClick={() => {
          onClose();
          onTogglePinned();
        }}
      >
        {pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
        {pinned ? "取消置顶" : "置顶会话"}
      </button>
    </div>
  );
}

function Section({
  title,
  defaultOpen,
  action,
  children,
}: {
  title: string;
  defaultOpen?: boolean;
  action?: ReactNode;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen ?? false);
  return (
    <div>
      <div className="flex items-center">
        <button
          type="button"
          className="flex min-w-0 flex-1 items-center gap-1 px-2 py-1.5 text-xs font-medium text-muted-foreground hover:bg-accent hover:text-foreground"
          onClick={() => setOpen((current) => !current)}
        >
          <ChevronRight className={`size-3 transition-transform ${open ? "rotate-90" : ""}`} />
          <span className="truncate">{title}</span>
        </button>
        {action && <div className="shrink-0">{action}</div>}
      </div>
      {open && <div className="space-y-1 px-1 pb-1">{children}</div>}
    </div>
  );
}

function DataSources({
  dataFiles,
  diffs,
  connections,
  catalogs,
  batches,
  testResults,
  busy,
  onImport,
  onInsert,
  onPreview,
  onPreviewDiff,
  onDiscoverOne,
  onTestConnection,
  onExtractOne,
  onPreviewBatch,
  onOpenSettings,
}: {
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  connections: Connection[];
  catalogs: CatalogMap;
  batches: ExtractionBatchSummary[];
  testResults: TestMap;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string) => void;
  onPreviewDiff: (diffId: string) => void;
  onRefreshConnections: () => void;
  onDiscoverOne: (connectionId: string) => void;
  onTestConnection: (connectionId: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
  onOpenSettings: () => void;
}) {
  const databaseConns = connections.filter(
    (c) => c.kind === "postgres" || c.kind === "sqlite" || c.kind === "snowflake",
  );
  const storageConns = connections.filter((c) => c.kind === "s3");
  const apiConns = connections.filter((c) => c.kind === "http");

  return (
    <div className="space-y-4">
      <section className="space-y-1.5">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-xs font-medium">
            <FolderOpen className="size-3.5" />
            本地文件
            {dataFiles && dataFiles.length > 0 && (
              <Badge variant="outline" className="h-5 px-1 text-[10px]">
                {dataFiles.length}
              </Badge>
            )}
          </div>
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onImport}>
            <Plus className="size-3" />
            导入
          </Button>
        </div>
        {dataFiles === null ? (
          <p className="text-[11px] text-muted-foreground">正在读取文件…</p>
        ) : dataFiles.length === 0 ? (
          <p className="px-2 py-1 text-[11px] text-muted-foreground">
            还没有 CSV / Excel / JSON / Parquet 等数据文件。点"导入"从本地选择。
          </p>
        ) : (
          <div className="space-y-0.5">
            {dataFiles.slice(0, 6).map((file) => (
              <div key={file.path} className="flex items-center gap-1 rounded-md hover:bg-accent">
                <button
                  type="button"
                  className="min-w-0 flex-1 px-2 py-1 text-left disabled:opacity-50"
                  disabled={busy}
                  onClick={() => onPreview(file.path)}
                >
                  <span className="block break-all font-mono text-[11px]">{file.path}</span>
                  <span className="block text-[10px] text-muted-foreground">
                    {formatBytes(file.bytes)} · {formatTime(file.modifiedAt)}
                  </span>
                </button>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 shrink-0 px-2 text-[10px]"
                  disabled={busy}
                  onClick={() => onInsert(`[引用] ${file.path}`)}
                >
                  引用
                </Button>
              </div>
            ))}
          </div>
        )}
      </section>

      <ConnectionsGroup
        title="数据库"
        icon={<Database className="size-3.5" />}
        connections={databaseConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        action={
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" disabled={busy} onClick={onOpenSettings}>
            <Plus className="size-3" />
            连接
          </Button>
        }
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      <ConnectionsGroup
        title="对象存储"
        icon={<Archive className="size-3.5" />}
        connections={storageConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      <ConnectionsGroup
        title="API"
        icon={<Globe className="size-3.5" />}
        connections={apiConns}
        catalogs={catalogs}
        testResults={testResults}
        busy={busy}
        onDiscoverOne={onDiscoverOne}
        onTestConnection={onTestConnection}
        onExtractOne={onExtractOne}
        onPreviewBatch={onPreviewBatch}
      />

      {connections.length === 0 && (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">
          还没有数据连接。在项目设置（左栏顶部齿轮图标）里添加 PostgreSQL / Snowflake / S3 / HTTP / SQLite
          连接，保存后自动出现在这里。
        </p>
      )}

      {batches.length > 0 && (
        <section className="space-y-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">已抽取批次（{batches.length}）</h3>
          <div className="space-y-0.5">
            {batches.slice(0, 8).map((batch) => (
              <button
                key={batch.extractionId}
                type="button"
                className="flex w-full items-center gap-1 rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy || batch.status !== "committed"}
                onClick={() => onPreviewBatch(batch)}
              >
                <CheckCircle2 className="size-3 shrink-0 text-success" />
                <span className="min-w-0 flex-1 truncate font-mono text-[11px]">{batch.resource}</span>
                <span className="shrink-0 text-[10px] text-muted-foreground">
                  {batch.rowCount.toLocaleString("zh-CN")} 行
                </span>
              </button>
            ))}
          </div>
        </section>
      )}

      {diffs.length > 0 && (
        <section className="space-y-1">
          <h3 className="text-[11px] font-medium text-muted-foreground">对比结果（{diffs.length}）</h3>
          <div className="space-y-0.5">
            {diffs.slice(0, 3).map((diff) => (
              <button
                key={diff.diffId}
                type="button"
                className="w-full rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy}
                onClick={() => onPreviewDiff(diff.diffId)}
              >
                <span className="block break-all font-mono text-[10px]">
                  {refLabel(diff.left)} ↔ {refLabel(diff.right)}
                </span>
                <span className="block text-[10px] text-muted-foreground">
                  {diff.status === "succeeded" && diff.counts
                    ? `+${diff.counts.added} −${diff.counts.removed} ~${diff.counts.changed}`
                    : (diff.errorCode ?? diff.status)}
                </span>
              </button>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

function ConnectionsGroup({
  title,
  icon,
  connections,
  catalogs,
  testResults,
  busy,
  action,
  onDiscoverOne,
  onTestConnection,
  onExtractOne,
  onPreviewBatch,
}: {
  title: string;
  icon: ReactNode;
  connections: Connection[];
  catalogs: CatalogMap;
  testResults: TestMap;
  busy: boolean;
  action?: ReactNode;
  onDiscoverOne: (id: string) => void;
  onTestConnection: (id: string) => void;
  onExtractOne: (connectionId: string, resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
}) {
  if (connections.length === 0 && !action) return null;
  return (
    <section className="space-y-1">
      <div className="flex items-center gap-1.5 text-xs font-medium">
        {icon}
        {title}
        <Badge variant="outline" className="h-5 px-1 text-[10px]">
          {connections.length}
        </Badge>
        <div className="ml-auto">{action}</div>
      </div>
      <div className="space-y-0.5">
        {connections.map((conn) => (
          <ConnectionRow
            key={conn.connectionId}
            connection={conn}
            catalogEntry={catalogs[conn.connectionId]}
            testResult={testResults[conn.connectionId]}
            busy={busy}
            onDiscover={() => onDiscoverOne(conn.connectionId)}
            onTest={() => onTestConnection(conn.connectionId)}
            onExtract={(resource) => onExtractOne(conn.connectionId, resource)}
            onPreviewBatch={onPreviewBatch}
          />
        ))}
      </div>
    </section>
  );
}

function ConnectionRow({
  connection,
  catalogEntry,
  testResult,
  busy,
  onDiscover,
  onTest,
  onExtract,
  onPreviewBatch,
}: {
  connection: Connection;
  catalogEntry: CatalogMap[string] | undefined;
  testResult: { ok: boolean; detail: string } | undefined;
  busy: boolean;
  onDiscover: () => void;
  onTest: () => void;
  onExtract: (resource: string) => void;
  onPreviewBatch: (batch: ExtractionBatchSummary) => void;
}) {
  const [open, setOpen] = useState(false);

  const statusBadge = () => {
    if (testResult?.ok)
      return (
        <Badge variant="outline" className="h-5 border-success/60 bg-success/5 text-[10px] text-success">
          ✅
        </Badge>
      );
    if (testResult && !testResult.ok)
      return (
        <Badge variant="outline" className="h-5 border-destructive/60 bg-destructive/5 text-[10px] text-destructive">
          ⚠️
        </Badge>
      );
    return (
      <Badge variant="outline" className="h-5 text-[10px] text-muted-foreground">
        未测试
      </Badge>
    );
  };

  return (
    <div>
      <button
        type="button"
        className="flex w-full items-center gap-1 px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
        disabled={busy}
        onClick={() => setOpen((current) => !current)}
      >
        <ChevronRight className={`size-3 shrink-0 transition-transform ${open ? "rotate-90" : ""}`} />
        <span className="min-w-0 flex-1 truncate text-[11px]">
          {connection.label || connection.connectionId}
          <span className="ml-1 font-mono text-[10px] text-muted-foreground">{connection.kind}</span>
        </span>
        {statusBadge()}
      </button>
      {open && (
        <div className="space-y-1 px-2 py-1.5">
          {!catalogEntry && (
            <div className="flex gap-1">
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onDiscover}>
                发现表
              </Button>
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                测试连接
              </Button>
            </div>
          )}
          {catalogEntry?.loading && <p className="text-[11px] text-muted-foreground">正在发现资源…</p>}
          {catalogEntry?.error && <ErrorNotice variant="compact" message={catalogEntry.error} />}
          {catalogEntry?.catalog?.resources && catalogEntry.catalog.resources.length > 0 ? (
            <>
              <div className="space-y-0.5">
                {catalogEntry.catalog.resources.map((resource) => {
                  const existingBatch = catalogEntry.batches.find((b) => b.resource === resource.resource);
                  return (
                    <div key={resource.resource} className="flex items-center gap-1">
                      <span className="min-w-0 flex-1 truncate font-mono text-[10px]">{resource.resource}</span>
                      {existingBatch ? (
                        <button
                          type="button"
                          className="shrink-0 text-[10px] text-muted-foreground hover:text-foreground"
                          disabled={busy || existingBatch.status !== "committed"}
                          onClick={() => onPreviewBatch(existingBatch)}
                        >
                          已抽 {existingBatch.rowCount}行
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="shrink-0 text-[10px] text-primary hover:underline"
                          disabled={busy}
                          onClick={() => onExtract(resource.resource)}
                        >
                          抽取
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
              <div className="flex gap-1 pt-1">
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onDiscover}>
                  刷新
                </Button>
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[10px]" disabled={busy} onClick={onTest}>
                  测试
                </Button>
              </div>
            </>
          ) : null}
        </div>
      )}
    </div>
  );
}

function Rules({ policy }: { policy: ProjectPolicy | null }) {
  if (!policy) return <p className="text-[11px] text-muted-foreground">正在读取策略…</p>;
  const samples = policy.context.samples;
  const rows: [string, string][] = [
    ["采样", samples.allowedEndpoints.length > 0 ? `${samples.rows} 行` : "关闭"],
    ["白名单列", samples.columns.length > 0 ? `${samples.columns.length} 列` : "无"],
    ["工具授权", `${policy.grants.length} 条`],
    ["连接授权", `${policy.connectionGrants.length} 条`],
    ["样本端点", `${samples.allowedEndpoints.length} 个`],
    ["token 预算", policy.context.tokenBudget > 0 ? `${policy.context.tokenBudget}` : "不限"],
  ];
  return (
    <div className="space-y-3">
      <dl className="space-y-1.5">
        {rows.map(([label, value]) => (
          <div key={label} className="flex items-center justify-between gap-2 text-[11px]">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="font-medium">{value}</dd>
          </div>
        ))}
      </dl>
      <p className="text-[11px] text-muted-foreground">
        连接与工具的默认授权规则。编辑：在项目设置（齿轮图标）里改，或让 agent 在会话中调整。
      </p>
    </div>
  );
}

function SqlSection(props: {
  batches: ExtractionBatchSummary[];
  queryAttempt: QueryAttempt | null;
  busy: boolean;
  onRunQuery: (sql: string, inputs: QueryInput[]) => void;
  onPreviewQuery: () => void;
}) {
  const { batches, queryAttempt, busy } = props;
  const [sql, setSql] = useState("SELECT * FROM input1 LIMIT 100");
  const [aliases, setAliases] = useState<Record<string, string>>({});

  const committed = batches.filter((b) => b.status === "committed");
  const inputs = committed
    .filter((b) => aliases[b.extractionId])
    .map((b) => ({ alias: aliases[b.extractionId]!.trim(), table: b.table }));

  const toggleBatch = (extractionId: string, checked: boolean) => {
    setAliases((current) => {
      const next = { ...current };
      if (!checked) {
        delete next[extractionId];
        return next;
      }
      const used = new Set(Object.values(next));
      let i = 1;
      while (used.has(`input${i}`)) i += 1;
      next[extractionId] = `input${i}`;
      return next;
    });
  };

  const runDisabled = busy || !sql.trim() || inputs.length === 0;

  return (
    <div className="space-y-3">
      {committed.length === 0 ? (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">
          先在"数据源"里抽取至少一个表（连接展开 → 抽取），才能跑 SQL。
        </p>
      ) : (
        <>
          <div className="space-y-1">
            <p className="text-[10px] text-muted-foreground">
              选择输入批次 → 自动分配别名（input1 / input2 …），然后写 SQL
            </p>
            {committed.map((batch) => {
              const selected = aliases[batch.extractionId] !== undefined;
              return (
                <div key={batch.extractionId} className="flex items-center gap-1 text-[11px]">
                  <input
                    type="checkbox"
                    checked={selected}
                    disabled={busy}
                    onChange={(e) => toggleBatch(batch.extractionId, e.target.checked)}
                  />
                  <span className="flex-1 truncate font-mono">{batch.resource}</span>
                  {selected && (
                    <input
                      className="h-6 w-20 rounded border border-input bg-transparent px-1 text-[10px] font-mono"
                      value={aliases[batch.extractionId]}
                      onChange={(e) => setAliases((current) => ({ ...current, [batch.extractionId]: e.target.value }))}
                    />
                  )}
                </div>
              );
            })}
          </div>
          <Textarea
            className="min-h-20 text-[11px] font-mono"
            value={sql}
            placeholder="SELECT * FROM input1 LIMIT 100"
            disabled={busy}
            spellCheck={false}
            onChange={(e) => setSql(e.target.value)}
          />
          <Button
            size="sm"
            variant="outline"
            className="h-7 w-full text-xs"
            disabled={runDisabled}
            onClick={() => props.onRunQuery(sql, inputs)}
          >
            运行 SQL
          </Button>
        </>
      )}

      {queryAttempt && (
        <button
          type="button"
          className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:opacity-50"
          disabled={busy || queryAttempt.record.status !== "succeeded"}
          onClick={props.onPreviewQuery}
        >
          <span className="flex items-center gap-1.5">
            {queryAttempt.record.status === "succeeded" ? (
              <CheckCircle2 className="size-3.5 shrink-0 text-success" />
            ) : (
              <XCircle className="size-3.5 shrink-0 text-destructive" />
            )}
            <span className="truncate font-mono text-[10px]">{queryAttempt.record.queryId}</span>
          </span>
          <span className="block text-[10px] text-muted-foreground">
            {queryAttempt.record.status === "succeeded"
              ? `${queryAttempt.record.rowCount?.toLocaleString("zh-CN") ?? "?"} 行`
              : (queryAttempt.record.errorCode ?? "失败")}
          </span>
        </button>
      )}
    </div>
  );
}

function refLabel(ref: {
  path?: string;
  connectionId?: string;
  resource?: string;
  extractionId?: string;
  queryId?: string;
}) {
  if (ref.queryId) return `查询 ${ref.queryId.slice(-6)}`;
  if (ref.extractionId) return `批次 ${ref.extractionId.slice(-6)}`;
  if (ref.path) return ref.path.split("/").pop() ?? ref.path;
  if (ref.resource) return ref.resource;
  return "(无)";
}
