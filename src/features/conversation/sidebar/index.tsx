import { Database, ClipboardList, FileCode, Plus, TableProperties } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { Tooltip } from "@/components/ui/tooltip";
import { TasksCard } from "@/features/run/tasks-card";
import { ScriptsPanel } from "@/features/scripts/scripts-panel";
import type { ScriptSelection } from "@/features/scripts/script-selection";
import { useDictionary } from "@/i18n/locale";
import type { DatasetRef } from "@/lib/generated";

import { DataSources, type DataSourcesProps } from "./data-sources";
import { ParquetPanel, type ParquetPanelProps } from "./parquet-panel";

type SidebarTabKey = "tasks" | "dataSources" | "parquet" | "scripts";

export type ConversationSidePanelProps = {
  projectDir: string | null;
  /** Anything that blocks data mutations: conversation lock or a running workbench action. */
  busy: boolean;
  loading: boolean;
  data: Omit<DataSourcesProps, "busy">;
  parquet: ParquetPanelProps;
  scripts: {
    refreshKey: string | number;
    onOpenScript: (selection: ScriptSelection) => void;
  };
  tasks: {
    revision: number;
    onNewTask: () => void;
    onOpenSession: (sessionId: string) => void;
    onOpenScript: (selection: ScriptSelection) => void;
    onPreviewDataset: (dataset: DatasetRef) => void;
  };
};

const TABS: { key: SidebarTabKey; icon: React.ReactNode }[] = [
  { key: "tasks", icon: <ClipboardList className="size-4" /> },
  { key: "dataSources", icon: <Database className="size-4" /> },
  { key: "parquet", icon: <TableProperties className="size-4" /> },
  { key: "scripts", icon: <FileCode className="size-4" /> },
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
              aria-label={dict.sections[t.key]}
              aria-pressed={activeTab === t.key}
              onClick={() => setActiveTab(t.key)}
            >
              {t.icon}
            </Button>
          </Tooltip>
        ))}
      </header>

      {activeTab === "tasks" && (
        <div className="flex h-9 shrink-0 items-center border-b border-border/60 px-2">
          <Button
            size="sm"
            variant="ghost"
            className="h-7 w-full justify-start px-2 text-xs"
            disabled={locked}
            onClick={() => props.tasks.onNewTask()}
          >
            <Plus className="size-3.5" />
            {dict.newTask}
          </Button>
        </div>
      )}

      {/* Active tab content */}
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {activeTab === "tasks" && (
          <TasksCard
            projectDir={props.projectDir}
            disabled={props.busy}
            refreshKey={props.tasks.revision}
            onOpenSession={props.tasks.onOpenSession}
            onOpenScript={props.tasks.onOpenScript}
            onPreviewDataset={props.tasks.onPreviewDataset}
          />
        )}
        {activeTab === "dataSources" && <DataSources {...props.data} busy={locked} />}
        {activeTab === "parquet" && <ParquetPanel {...props.parquet} />}
        {activeTab === "scripts" && (
          <ScriptsPanel
            projectDir={props.projectDir}
            refreshKey={props.scripts.refreshKey}
            onOpenScript={props.scripts.onOpenScript}
          />
        )}
      </div>
    </div>
  );
}
