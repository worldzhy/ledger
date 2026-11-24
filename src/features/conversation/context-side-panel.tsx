import { useState, type ReactNode } from "react";
import { CheckCircle2, ChevronRight, Plus, XCircle } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ConnectionsCard } from "@/features/settings/connections-card";
import type { SessionRef } from "@/lib/api";
import type {
  ConversationSummary,
  DiffRecord,
  ProjectPolicy,
  RepeatableTask,
  RunRecord,
  SessionScope,
  WorkspaceDataFile,
} from "@/lib/generated";
import { formatBytes, formatTime, projectName } from "@/lib/labels";

const TOOLS = [
  { name: "workspace.read / write", usage: "读取或写入工作区文本文件" },
  { name: "db.query", usage: "在只读连接上执行 SQL" },
  { name: "data.fetch", usage: "HTTP 请求结果写入工作区" },
  { name: "data.discover / extract", usage: "发现资源并抽取为 Parquet 批次" },
  { name: "data.diff", usage: "对两个批次做记录级对比" },
  { name: "model.infer", usage: "对单个文件做结构化提取" },
];

type Props = {
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  policy: ProjectPolicy | null;
  tasks: RepeatableTask[];
  runs: RunRecord[];
  target: SessionRef | null;
  workspace: string | null;
  projects: string[];
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  loading: boolean;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string) => void;
  onPreviewDiff: (diffId: string) => void;
  onOpenRun: (runId: string) => void;
  onSwitchProject: (path: string | null) => void;
  onOpenSession: (session: ConversationSummary) => void;
  onCreateSession: (scope: SessionScope) => void;
};

export function ConversationSidePanel(props: Props) {
  const locked = props.busy || props.loading;

  return (
    <div className="space-y-2">
      <div className="space-y-2 rounded-md border p-2">
        <select
          className="h-8 w-full min-w-0 rounded-md border border-input bg-background px-2 text-sm"
          value={props.workspace ?? ""}
          disabled={locked}
          aria-label="切换项目"
          onChange={(event) => {
            const next = event.target.value;
            if (next !== (props.workspace ?? "")) {
              props.onSwitchProject(next || null);
            }
          }}
        >
          <option value="">临时项目</option>
          {props.projects.map((path) => (
            <option key={path} value={path}>
              {projectName(path)}
            </option>
          ))}
        </select>
        <div className="flex gap-1">
          <Button
            size="sm"
            variant="outline"
            className="flex-1"
            disabled={locked || !props.workspace}
            title="在当前项目新建会话"
            onClick={() => props.onCreateSession("project")}
          >
            <Plus />
            新建
          </Button>
          <Button
            size="sm"
            variant="outline"
            className="flex-1"
            disabled={locked}
            title="新建不属于任何项目的临时会话"
            onClick={() => props.onCreateSession("temporary")}
          >
            临时
          </Button>
        </div>
      </div>

      <section className="space-y-1">
        <h3 className="px-1 text-[11px] font-medium text-muted-foreground">会话</h3>
        <div className="max-h-56 space-y-2 overflow-y-auto pr-0.5">
          {props.sessions.length === 0 ? (
            <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
              {props.workspace ? "当前项目还没有会话。" : "还没有临时会话。"}点击“新建”或“临时”开始。
            </p>
          ) : (
            <SessionGroup
              label={props.workspace ? "项目会话" : "临时会话"}
              sessions={props.sessions}
              activeId={props.activeSessionId}
              disabled={locked}
              onOpen={props.onOpenSession}
            />
          )}
        </div>
      </section>

      {props.target ? (
        <>
          <Section title="数据源" defaultOpen>
            <DataSources
              dataFiles={props.dataFiles}
              diffs={props.diffs}
              target={props.target}
              busy={props.busy}
              onImport={props.onImport}
              onInsert={props.onInsert}
              onPreview={props.onPreview}
              onPreviewDiff={props.onPreviewDiff}
            />
          </Section>
          <Section title="规则">
            <Rules policy={props.policy} />
          </Section>
          <Section title="技能">
            <Skills tasks={props.tasks} busy={props.busy} onInsert={props.onInsert} />
          </Section>
          <Section title="记录">
            <Runs runs={props.runs} onOpenRun={props.onOpenRun} />
          </Section>
        </>
      ) : (
        <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
          新建或选择会话后，这里显示数据源、规则、技能与记录。
        </p>
      )}
    </div>
  );
}

function SessionGroup({
  label,
  sessions,
  activeId,
  disabled,
  onOpen,
}: {
  label: string;
  sessions: ConversationSummary[];
  activeId: string | null;
  disabled: boolean;
  onOpen: (session: ConversationSummary) => void;
}) {
  if (sessions.length === 0) {
    return null;
  }
  return (
    <div className="space-y-0.5">
      <p className="px-1 text-[10px] text-muted-foreground">{label}</p>
      {sessions.map((session) => (
        <button
          key={session.id}
          type="button"
          className={
            session.id === activeId
              ? "w-full rounded-md border border-primary/40 bg-primary/5 px-2 py-1 text-left"
              : "w-full rounded-md px-2 py-1 text-left hover:bg-accent disabled:opacity-50"
          }
          disabled={disabled}
          onClick={() => onOpen(session)}
        >
          <span className="block truncate text-xs">{session.title}</span>
          <span className="block text-[10px] text-muted-foreground">{formatTime(session.updatedAt)}</span>
        </button>
      ))}
    </div>
  );
}

/** Collapsible block of the context column; sections stack vertically. */
function Section({
  title,
  defaultOpen = false,
  children,
}: {
  title: string;
  defaultOpen?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <section className="overflow-hidden rounded-md border">
      <button
        type="button"
        className="flex w-full items-center justify-between gap-2 bg-muted/40 px-2 py-1.5 text-xs font-medium hover:bg-accent"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
      >
        <span>{title}</span>
        <ChevronRight
          className={
            open
              ? "size-3.5 shrink-0 rotate-90 text-muted-foreground transition-transform"
              : "size-3.5 shrink-0 text-muted-foreground transition-transform"
          }
        />
      </button>
      {open && <div className="border-t px-2 py-2">{children}</div>}
    </section>
  );
}

function refLabel(ref: DiffRecord["left"]): string {
  switch (ref.kind) {
    case "workspaceFile":
      return ref.path;
    case "extractionBatch":
      return `${ref.resource}#${ref.extractionId}`;
    case "queryResult":
      return `查询 ${ref.queryId.slice(0, 8)}`;
  }
}

function DataSources({
  dataFiles,
  diffs,
  target,
  busy,
  onImport,
  onInsert,
  onPreview,
  onPreviewDiff,
}: {
  dataFiles: WorkspaceDataFile[] | null;
  diffs: DiffRecord[];
  target: SessionRef;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onPreview: (path: string) => void;
  onPreviewDiff: (diffId: string) => void;
}) {
  return (
    <div className="space-y-4">
      <section className="space-y-1.5">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-medium">工作区文件</h3>
          <Button size="sm" variant="ghost" className="h-7 px-2 text-xs" disabled={busy} onClick={onImport}>
            导入
          </Button>
        </div>
        <p className="text-[11px] text-muted-foreground">
          模型可见工作区全部文件；这里列出 CSV / Excel / JSON / Parquet 等数据文件。
        </p>
        {dataFiles === null ? (
          <p className="text-[11px] text-muted-foreground">正在读取文件…</p>
        ) : dataFiles.length === 0 ? (
          <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
            当前会话工作区没有 CSV / Excel / JSON / Parquet 等数据文件。
          </p>
        ) : (
          <div className="space-y-0.5">
            {dataFiles.map((file) => (
              <div key={file.path} className="flex items-center gap-1 rounded-md hover:bg-accent">
                <button
                  type="button"
                  className="min-w-0 flex-1 px-2 py-1.5 text-left disabled:opacity-50"
                  disabled={busy}
                  onClick={() => onPreview(file.path)}
                >
                  <span className="block break-all font-mono text-[11px]">{file.path}</span>
                  <span className="block text-[11px] text-muted-foreground">
                    {formatBytes(file.bytes)} · {formatTime(file.modifiedAt)}
                  </span>
                </button>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-7 shrink-0 px-2 text-xs"
                  disabled={busy}
                  onClick={() => onInsert(`[引用] ${file.path}`)}
                >
                  引用
                </Button>
              </div>
            ))}
          </div>
        )}
        <p className="text-[11px] text-muted-foreground">点击文件在右侧预览；“引用”把相对路径插入草稿。</p>
      </section>

      <section className="space-y-1.5">
        <h3 className="text-xs font-medium">对比结果</h3>
        {diffs.length === 0 ? (
          <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
            还没有对比记录。在会话中让模型对比两个文件后，结果会出现在这里。
          </p>
        ) : (
          <div className="space-y-0.5">
            {diffs.slice(0, 5).map((diff) => (
              <button
                key={diff.diffId}
                type="button"
                className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy}
                onClick={() => onPreviewDiff(diff.diffId)}
              >
                <span className="block break-all font-mono text-[11px]">
                  {refLabel(diff.left)} ↔ {refLabel(diff.right)}
                </span>
                <span className="block text-[11px] text-muted-foreground">
                  {diff.status === "succeeded" && diff.counts
                    ? `新增 ${diff.counts.added} · 删除 ${diff.counts.removed} · 变更 ${diff.counts.changed}`
                    : (diff.errorCode ?? diff.status)}
                  {" · "}
                  {formatTime(diff.finishedAt)}
                </span>
              </button>
            ))}
          </div>
        )}
      </section>

      <section className="space-y-1.5">
        <p className="text-[11px] text-muted-foreground">
          {target.scope === "temporary"
            ? "连接保存在临时会话自己的工作区，不影响任何项目。"
            : "连接保存在当前项目工作区；会话中可让模型通过 db.query 读取只读连接。"}
        </p>
        <ConnectionsCard disabled={busy} target={target} />
      </section>
    </div>
  );
}

function Rules({ policy }: { policy: ProjectPolicy | null }) {
  if (!policy) {
    return <p className="text-[11px] text-muted-foreground">正在读取策略…</p>;
  }
  const samples = policy.context.samples;
  const rows: [string, string][] = [
    ["采样", samples.enabled ? `${samples.rows} 行` : "关闭"],
    ["白名单列", samples.columns.length > 0 ? `${samples.columns.length} 列` : "无"],
    ["工具授权", `${policy.grants.length} 条`],
    ["连接授权", `${policy.connectionGrants.length} 条`],
    ["公网样本", samples.allowPublicEndpoint ? "允许" : "禁止"],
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
        策略 v{policy.version}。采样只上送白名单列，原始数据不出设备；在设置页调整上下文策略与授权。
      </p>
    </div>
  );
}

function Skills({
  tasks,
  busy,
  onInsert,
}: {
  tasks: RepeatableTask[];
  busy: boolean;
  onInsert: (text: string) => void;
}) {
  return (
    <div className="space-y-4">
      <section className="space-y-1.5">
        <h3 className="text-xs font-medium">可复用任务</h3>
        {tasks.length === 0 ? (
          <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
            暂无任务，可在执行页把成功的运行保存为任务。
          </p>
        ) : (
          <div className="space-y-0.5">
            {tasks.map((task) => (
              <button
                key={task.id}
                type="button"
                className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy}
                onClick={() => onInsert(`[任务] ${task.name}\n\`\`\`\n${task.command}\n\`\`\``)}
              >
                <span className="flex items-center justify-between gap-2">
                  <span className="truncate text-xs">{task.name}</span>
                  <span className="shrink-0 text-[10px] text-muted-foreground">
                    {task.network === "enabled" ? "联网" : "离线"}
                  </span>
                </span>
                <span className="block truncate font-mono text-[11px] text-muted-foreground">{task.command}</span>
              </button>
            ))}
          </div>
        )}
        <p className="text-[11px] text-muted-foreground">点击任务把名称与命令插入草稿。</p>
      </section>

      <section className="space-y-1.5">
        <h3 className="text-xs font-medium">内置工具</h3>
        <ul className="space-y-1">
          {TOOLS.map((tool) => (
            <li key={tool.name}>
              <span className="block font-mono text-[11px]">{tool.name}</span>
              <span className="block text-[11px] text-muted-foreground">{tool.usage}</span>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}

function Runs({ runs, onOpenRun }: { runs: RunRecord[]; onOpenRun: (runId: string) => void }) {
  if (runs.length === 0) {
    return (
      <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
        还没有运行记录，执行结果会出现在这里。
      </p>
    );
  }
  return (
    <div className="space-y-0.5">
      {runs.slice(0, 10).map((run) => (
        <button
          key={run.id}
          type="button"
          className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent"
          onClick={() => onOpenRun(run.id)}
        >
          <span className="flex items-center gap-1.5">
            {run.exitCode === 0 && !run.timedOut ? (
              <CheckCircle2 className="size-3.5 shrink-0 text-success" />
            ) : (
              <XCircle className="size-3.5 shrink-0 text-destructive" />
            )}
            <span className="truncate font-mono text-[11px]">{run.command}</span>
          </span>
          <span className="block text-[11px] text-muted-foreground">{formatTime(run.startedAt)}</span>
        </button>
      ))}
      <p className="px-2 pt-1 text-[11px] text-muted-foreground">点击记录跳转到执行页查看。</p>
    </div>
  );
}
