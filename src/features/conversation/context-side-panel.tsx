import { useState, type ReactNode } from "react";
import { CheckCircle2, ChevronRight, XCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConnectionsCard } from "@/features/settings/connections-card";
import { ModelEndpointsCard } from "@/features/settings/model-endpoints-card";
import type { SessionRef } from "@/lib/api";
import type { ConnectionProfile, ProjectPolicy, RepeatableTask, RunRecord, WorkspaceDataFile } from "@/lib/generated";
import { driverLabel, formatBytes, formatTime } from "@/lib/labels";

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
  connections: ConnectionProfile[];
  policy: ProjectPolicy | null;
  tasks: RepeatableTask[];
  runs: RunRecord[];
  target: SessionRef;
  busy: boolean;
  onImport: () => void;
  onInsert: (text: string) => void;
  onOpenRun: (runId: string) => void;
};

export function ConversationSidePanel(props: Props) {
  return (
    <div className="space-y-2">
      <Section title="数据源" defaultOpen>
        <DataSources {...props} />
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
      <Section title="配置" defaultOpen>
        <Config target={props.target} busy={props.busy} />
      </Section>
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

function Config({ target, busy }: { target: SessionRef; busy: boolean }) {
  return (
    <div className="space-y-4">
      <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
        {target.scope === "temporary"
          ? "临时会话的模型与连接配置写入它自己的临时工作区，不会影响任何项目。"
          : "这里的配置写入当前项目工作区的 .ledger 目录。"}
      </p>
      <ModelEndpointsCard disabled={busy} target={target} />
      <ConnectionsCard disabled={busy} target={target} />
    </div>
  );
}

function DataSources({ dataFiles, connections, busy, onImport, onInsert }: Props) {
  return (
    <div className="space-y-4">
      <section className="space-y-1.5">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-medium">工作区文件</h3>
          <Button size="sm" variant="ghost" className="h-7 px-2 text-xs" disabled={busy} onClick={onImport}>
            导入
          </Button>
        </div>
        {dataFiles === null ? (
          <p className="text-[11px] text-muted-foreground">正在读取文件…</p>
        ) : dataFiles.length === 0 ? (
          <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
            当前会话工作区没有 CSV / JSON / Parquet 等数据文件。
          </p>
        ) : (
          <div className="space-y-0.5">
            {dataFiles.map((file) => (
              <button
                key={file.path}
                type="button"
                className="w-full rounded-md px-2 py-1.5 text-left hover:bg-accent disabled:opacity-50"
                disabled={busy}
                onClick={() => onInsert(`[引用] ${file.path}`)}
              >
                <span className="block break-all font-mono text-[11px]">{file.path}</span>
                <span className="block text-[11px] text-muted-foreground">
                  {formatBytes(file.bytes)} · {formatTime(file.modifiedAt)}
                </span>
              </button>
            ))}
          </div>
        )}
        <p className="text-[11px] text-muted-foreground">点击文件把相对路径插入草稿。</p>
      </section>

      <section className="space-y-1.5">
        <h3 className="text-xs font-medium">数据库连接</h3>
        {connections.length === 0 ? (
          <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
            还没有配置连接，可在设置页添加。
          </p>
        ) : (
          <div className="space-y-1">
            {connections.map((connection) => (
              <div key={connection.id} className="rounded-md border px-2 py-1.5">
                <span className="flex items-center justify-between gap-2">
                  <span className="truncate text-xs">{connection.label}</span>
                  {connection.readOnly && (
                    <Badge variant="outline" className="text-[10px]">
                      只读
                    </Badge>
                  )}
                </span>
                <span className="block truncate text-[11px] text-muted-foreground">
                  {driverLabel(connection.driver)}
                </span>
              </div>
            ))}
          </div>
        )}
        <p className="text-[11px] text-muted-foreground">会话中可让模型通过 db.query 读取只读连接。</p>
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
