import { Plus } from "lucide-react";

import { Button } from "@/components/ui/button";
import { TasksCard } from "@/features/run/tasks-card";
import { useDictionary } from "@/i18n/locale";
import type { ProjectPolicy, RepeatableTask, RunRecord } from "@/lib/generated";

import { DataSources, type DataSourcesProps } from "./data-sources";
import { Rules } from "./rules";
import { Section } from "./section";
import { SessionList, type SessionListProps } from "./session-list";
import { SqlSection, type SqlSectionProps } from "./sql-section";

export type ConversationSidePanelProps = {
  projectDir: string | null;
  policy: ProjectPolicy | null;
  /** Anything that blocks data mutations: conversation lock or a running workbench action. */
  busy: boolean;
  loading: boolean;
  session: Omit<SessionListProps, "loading" | "busy"> & {
    onCreateSession: () => void;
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
  const dict = useDictionary().conversation.sidebar;

  return (
    <div className="space-y-2">
      {props.projectDir ? (
        <>
          <Section
            title={dict.sections.session}
            defaultOpen
            action={
              <Button
                size="sm"
                variant="ghost"
                className="h-6 px-2 text-[11px]"
                disabled={locked || !props.projectDir}
                onClick={() => props.session.onCreateSession()}
              >
                <Plus className="size-3" />
                {dict.newSession}
              </Button>
            }
          >
            <SessionList {...props.session} loading={props.loading} busy={locked} />
          </Section>

          <Section title={dict.sections.dataSources} defaultOpen>
            <DataSources {...props.data} busy={locked} />
          </Section>

          <Section title={dict.sections.sql}>
            <SqlSection {...props.sql} busy={locked} />
          </Section>

          <Section title={dict.sections.rules}>
            <Rules policy={props.policy} />
          </Section>

          <Section title={dict.sections.tasks}>
            <TasksCard
              record={props.tasks.activeRun}
              projectDir={props.projectDir}
              disabled={props.busy}
              refreshKey={props.tasks.revision}
              onRun={props.tasks.onRun}
            />
          </Section>
        </>
      ) : (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.empty}</p>
      )}
    </div>
  );
}
