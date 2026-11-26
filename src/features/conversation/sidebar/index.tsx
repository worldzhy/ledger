import { Plus } from "lucide-react";

import { Button } from "@/components/ui/button";
import { TasksCard } from "@/features/run/tasks-card";
import type { SessionRef } from "@/lib/api";
import type { ProjectPolicy, RepeatableTask, RunRecord, SessionScope } from "@/lib/generated";

import { DataSources, type DataSourcesProps } from "./data-sources";
import { Rules } from "./rules";
import { Section } from "./section";
import { SessionList, type SessionListProps } from "./session-list";
import { SqlSection, type SqlSectionProps } from "./sql-section";

export type ConversationSidePanelProps = {
  target: SessionRef | null;
  workspace: string | null;
  policy: ProjectPolicy | null;
  /** Anything that blocks data mutations: conversation lock or a running workbench action. */
  busy: boolean;
  loading: boolean;
  session: Omit<SessionListProps, "loading" | "busy"> & {
    onCreateSession: (scope: SessionScope) => void;
  };
  data: Omit<DataSourcesProps, "busy">;
  sql: Omit<SqlSectionProps, "busy">;
  tasks: {
    activeRun: RunRecord | null;
    revision: number;
    onRun: (task: RepeatableTask) => void;
  };
};

export function ConversationSidePanel(props: ConversationSidePanelProps) {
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
                onClick={() => props.session.onCreateSession("project")}
              >
                <Plus className="size-3" />
                新建
              </Button>
            }
          >
            <SessionList {...props.session} loading={props.loading} busy={locked} />
          </Section>

          <Section title="数据源" defaultOpen>
            <DataSources {...props.data} busy={locked} />
          </Section>

          <Section title="SQL 查询">
            <SqlSection {...props.sql} busy={locked} />
          </Section>

          <Section title="规则">
            <Rules policy={props.policy} />
          </Section>

          <Section title="任务">
            <TasksCard
              record={props.tasks.activeRun}
              workspace={props.workspace}
              disabled={props.busy}
              refreshKey={props.tasks.revision}
              onRun={props.tasks.onRun}
            />
          </Section>
        </>
      ) : (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">新建或选择会话后，这里显示数据源、规则与任务。</p>
      )}
    </div>
  );
}
