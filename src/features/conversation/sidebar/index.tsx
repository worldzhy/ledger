import { Database, Table2, ListChecks, ClipboardList, Plus } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { Tooltip } from "@/components/ui/tooltip";
import { TasksCard } from "@/features/run/tasks-card";
import { useDictionary } from "@/i18n/locale";
import type { ProjectPolicy, RepeatableTask, RunRecord } from "@/lib/generated";

import { DataSources, type DataSourcesProps } from "./data-sources";
import { Rules } from "./rules";
import { SqlSection, type SqlSectionProps } from "./sql-section";

type SidebarTabKey = "tasks" | "dataSources" | "sql" | "rules";

export type ConversationSidePanelProps = {
  projectDir: string | null;
  policy: ProjectPolicy | null;
  /** Anything that blocks data mutations: conversation lock or a running workbench action. */
  busy: boolean;
  loading: boolean;
  data: Omit<DataSourcesProps, "busy">;
  sql: Omit<SqlSectionProps, "busy">;
  tasks: {
    activeRun: RunRecord | null;
    revision: number;
    onRun: (task: RepeatableTask) => void;
  };
};

const TABS: { key: SidebarTabKey; icon: React.ReactNode }[] = [
  { key: "tasks", icon: <ClipboardList className="size-4" /> },
  { key: "dataSources", icon: <Database className="size-4" /> },
  { key: "sql", icon: <Table2 className="size-4" /> },
  { key: "rules", icon: <ListChecks className="size-4" /> },
];

export function ConversationSidePanel(props: ConversationSidePanelProps) {
  const [activeTab, setActiveTab] = useState<SidebarTabKey>("tasks");
  const locked = props.busy || props.loading;
  const dict = useDictionary().conversation.sidebar;

  if (!props.projectDir) {
    return <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.empty}</p>;
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Horizontal icon tab bar */}
      <header className="flex h-10 shrink-0 items-center gap-1 bg-muted/40 px-2">
        {TABS.map((t) => (
          <Tooltip key={t.key} label={dict.sections[t.key]}>
            <Button
              size="sm"
              variant={activeTab === t.key ? "secondary" : "ghost"}
              className="relative h-7 w-7 p-0"
              onClick={() => setActiveTab(t.key)}
            >
              {t.icon}
            </Button>
          </Tooltip>
        ))}
        {activeTab === "tasks" && (
          <Tooltip label={dict.newTask}>
            <Button
              size="sm"
              variant="ghost"
              className="ml-auto h-7 w-7 p-0"
              disabled={locked}
              onClick={() => props.tasks.onRun({} as RepeatableTask)}
            >
              <Plus className="size-4" />
            </Button>
          </Tooltip>
        )}
      </header>

      {/* Active tab content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {activeTab === "tasks" && (
          <TasksCard
            record={props.tasks.activeRun}
            projectDir={props.projectDir}
            disabled={props.busy}
            refreshKey={props.tasks.revision}
            onRun={props.tasks.onRun}
          />
        )}
        {activeTab === "dataSources" && <DataSources {...props.data} busy={locked} />}
        {activeTab === "sql" && <SqlSection {...props.sql} busy={locked} />}
        {activeTab === "rules" && <Rules policy={props.policy} />}
      </div>
    </div>
  );
}
