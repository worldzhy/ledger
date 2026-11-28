import { MessagesSquare, Database, Table2, ListChecks, ClipboardList, Plus } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { TasksCard } from "@/features/run/tasks-card";
import { useDictionary } from "@/i18n/locale";
import type { ProjectPolicy, RepeatableTask, RunRecord } from "@/lib/generated";

import { DataSources, type DataSourcesProps } from "./data-sources";
import { Rules } from "./rules";
import { SessionList, type SessionListProps } from "./session-list";
import { SqlSection, type SqlSectionProps } from "./sql-section";

type SidebarTabKey = "session" | "dataSources" | "sql" | "rules" | "tasks";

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

const TABS: { key: SidebarTabKey; icon: React.ReactNode }[] = [
  { key: "session", icon: <MessagesSquare className="size-4" /> },
  { key: "dataSources", icon: <Database className="size-4" /> },
  { key: "sql", icon: <Table2 className="size-4" /> },
  { key: "rules", icon: <ListChecks className="size-4" /> },
  { key: "tasks", icon: <ClipboardList className="size-4" /> },
];

export function ConversationSidePanel(props: ConversationSidePanelProps) {
  const [activeTab, setActiveTab] = useState<SidebarTabKey>("session");
  const locked = props.busy || props.loading;
  const dict = useDictionary().conversation.sidebar;

  if (!props.projectDir) {
    return <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.empty}</p>;
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Horizontal icon tab bar */}
      <header className="flex h-10 shrink-0 items-center gap-1 border-b px-2">
        {TABS.map((t) => (
          <Button
            key={t.key}
            size="sm"
            variant={activeTab === t.key ? "secondary" : "ghost"}
            className="relative h-7 w-7 p-0"
            title={dict.sections[t.key]}
            onClick={() => setActiveTab(t.key)}
          >
            {t.icon}
          </Button>
        ))}
        {activeTab === "session" && (
          <Button
            size="sm"
            variant="ghost"
            className="ml-auto h-7 w-7 p-0"
            title={dict.newSession}
            disabled={locked}
            onClick={() => props.session.onCreateSession()}
          >
            <Plus className="size-4" />
          </Button>
        )}
      </header>

      {/* Active tab content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {activeTab === "session" && (
          <SessionList {...props.session} loading={props.loading} busy={locked} />
        )}
        {activeTab === "dataSources" && (
          <DataSources {...props.data} busy={locked} />
        )}
        {activeTab === "sql" && (
          <SqlSection {...props.sql} busy={locked} />
        )}
        {activeTab === "rules" && <Rules policy={props.policy} />}
        {activeTab === "tasks" && (
          <TasksCard
            record={props.tasks.activeRun}
            projectDir={props.projectDir}
            disabled={props.busy}
            refreshKey={props.tasks.revision}
            onRun={props.tasks.onRun}
          />
        )}
      </div>
    </div>
  );
}
