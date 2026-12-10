import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { ArtifactPreview, TransformRecord } from "@/lib/bindings";
import type { ScriptSelection } from "@/features/scripts/script-selection";

import { ConversationView } from "./conversation-view";

const { dagChanged, openSession } = vi.hoisted(() => ({
  dagChanged: { current: undefined as ((taskId: string) => void) | undefined },
  openSession: vi.fn(),
}));

vi.mock("@/lib/api", () => ({
  api: {
    createSession: vi.fn(),
    listTasks: vi.fn(),
    listTaskRunsByTask: vi.fn(),
    listTransforms: vi.fn(),
    backupList: vi.fn(),
    connections: vi.fn(),
    datasetListDiffs: vi.fn(),
    datasetPreview: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));
vi.mock("./use-conversation", () => ({
  useConversation: (options: { onDagChanged?: (taskId: string) => void }) => {
    dagChanged.current = options.onDagChanged;
    return {
      active: null,
      streaming: false,
      approvals: [],
      records: [],
      capabilitiesRevision: 0,
      draft: "",
      setDraft: vi.fn(),
      referenceInsertionRevision: 0,
      error: null,
      clearError: vi.fn(),
      restoreCardOpen: false,
      closeRestoreCard: vi.fn(),
      importedFiles: [],
      generatedFiles: [],
      diffs: [],
      previewDiff: vi.fn(),
      diffPreview: null,
      clearDiffPreview: vi.fn(),
      diffError: null,
      bottom: { hasMore: false, total: 0, next: vi.fn() },
      locked: false,
      openSession,
      send: vi.fn(),
      decide: vi.fn(),
      importFile: vi.fn(),
      insertReference: vi.fn(),
    };
  },
}));
vi.mock("./composer", () => ({ Composer: () => null }));
vi.mock("./message-list", () => ({ MessageList: () => null }));
vi.mock("./project-selector", () => ({
  ProjectSelector: ({
    onCreate,
    onRemove,
  }: {
    onCreate: (name: string, example?: string) => Promise<void>;
    onRemove: (path: string) => Promise<string | null>;
  }) => (
    <>
      <button onClick={() => void onCreate("example01", "example01")}>Create example</button>
      <button onClick={() => void onRemove("/project")}>Remove project</button>
    </>
  ),
}));
vi.mock("./task-create-card", () => ({
  TaskCreateCard: ({ onCreated }: { onCreated: () => void }) => (
    <button onClick={onCreated}>Finish task creation</button>
  ),
}));
vi.mock("../settings/project-settings", () => ({ ProjectSettings: () => null }));
vi.mock("../settings/system-settings", () => ({
  SystemSettings: ({ onSetProjectsRoot }: { onSetProjectsRoot: (path: string) => void }) => (
    <button onClick={() => onSetProjectsRoot("/new/root")}>Change projects root</button>
  ),
  SYSTEM_SECTION_ICONS: {},
}));
vi.mock("../run/tasks-card", () => ({
  TasksCard: ({ onOpenTask, refreshKey }: { onOpenTask: (taskId: string) => void; refreshKey: number }) => (
    <div>
      <span>tasks revision: {refreshKey}</span>
      <button onClick={() => onOpenTask("task-1")}>Task task-1</button>
      <button onClick={() => onOpenTask("task-2")}>Task task-2</button>
    </div>
  ),
}));
vi.mock("../inspector/inspector-panel", () => ({
  InspectorPanel: ({
    tab,
    task,
    onOpenScript,
    preview,
  }: {
    tab: string;
    task: { runId: string | null; onSelectRun: (runId: string) => void };
    onOpenScript: (selection: ScriptSelection) => void;
    preview: { script: ScriptSelection | null };
  }) =>
    tab === "task" ? (
      <div>
        <span>selected run: {task.runId ?? "none"}</span>
        <button onClick={() => task.onSelectRun("run-1")}>select run</button>
        <button
          onClick={() =>
            onOpenScript({
              kind: "declared",
              taskId: "task-1",
              taskName: "Task 1",
              script: {
                nodeId: "transform-1",
                name: "transform-1",
                language: "sql",
                code: "SELECT old_source",
                path: null,
              },
            })
          }
        >
          Open declared script
        </button>
      </div>
    ) : tab === "preview" ? (
      <div>
        <div>Preview panel</div>
        <span>{preview.script?.kind === "declared" ? preview.script.script.code : "no script"}</span>
        <button onClick={() => dagChanged.current?.("task-1")}>Update task-1 DAG</button>
        <button onClick={() => dagChanged.current?.("task-2")}>Update task-2 DAG</button>
      </div>
    ) : null,
}));

function renderView(projectDir: string | null = "/project", settingsState: "general" | null = null) {
  const props = {
    name: null,
    email: null,
    snapshot: null,
    projectDir,
    projects: projectDir ? [projectDir] : [],
    disabled: false,
    settingsState,
    onSettingsStateChange: vi.fn(),
    onSwitchProject: vi.fn(),
    onCreateProject: vi.fn(),
    onRemoveProject: vi.fn(),
    onSetProjectsRoot: vi.fn(),
    onReloadSnapshot: vi.fn(),
    onRefreshSnapshot: vi.fn(),
    onSelectEngine: vi.fn(),
    onPrepareEnvironment: vi.fn(),
  };
  function Harness() {
    const [tab, setTab] = useState<string | null>("task");
    return (
      <LocaleProvider locale="english">
        <ConversationView {...props} inspectorTab={tab} onInspectorTabChange={setTab} />
      </LocaleProvider>
    );
  }
  return { ...render(<Harness />), props };
}

describe("ConversationView task run selection", () => {
  beforeEach(() => {
    openSession.mockReset().mockResolvedValue(undefined);
    vi.mocked(api.createSession).mockReset().mockResolvedValue({
      id: "session-created",
      title: "New task",
      pinned: false,
      createdAt: "2026-12-10T00:00:00Z",
      updatedAt: "2026-12-10T00:00:00Z",
      messages: [],
    });
    vi.mocked(api.listTasks).mockReset().mockResolvedValue([]);
    vi.mocked(api.listTaskRunsByTask).mockReset().mockResolvedValue([]);
    vi.mocked(api.listTransforms).mockReset().mockResolvedValue([]);
    vi.mocked(api.backupList).mockReset().mockResolvedValue([]);
    vi.mocked(api.connections).mockReset().mockResolvedValue([]);
    vi.mocked(api.datasetListDiffs).mockReset().mockResolvedValue([]);
    vi.mocked(api.datasetPreview)
      .mockReset()
      .mockResolvedValue({
        path: "transforms/transform-1/result.parquet",
        kind: "table",
        bytes: 5718,
        truncated: false,
        text: null,
        headers: [],
        rows: [],
      } as ArtifactPreview);
  });

  it("does not query project data without an active project", () => {
    renderView(null);

    expect(api.connections).not.toHaveBeenCalled();
    expect(api.datasetListDiffs).not.toHaveBeenCalled();
    expect(api.listTasks).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("opens the new session and dismisses the creation card after task creation", async () => {
    const user = userEvent.setup();
    renderView();

    await user.click(screen.getByRole("button", { name: "New task" }));
    await user.click(await screen.findByRole("button", { name: "Finish task creation" }));

    expect(openSession).toHaveBeenCalledWith("session-created");
    expect(screen.queryByRole("button", { name: "Finish task creation" })).not.toBeInTheDocument();
  });

  it("clears the selected run whenever a task is opened", async () => {
    const user = userEvent.setup();
    renderView();

    await user.click(await screen.findByRole("button", { name: "Task task-1" }));
    await user.click(screen.getByRole("button", { name: "select run" }));
    expect(screen.getByText("selected run: run-1")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Task task-1" }));
    expect(screen.getByText("selected run: none")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Task task-2" }));
    expect(screen.getByText("selected run: none")).toBeInTheDocument();
  });

  it("invalidates only the declared script belonging to an updated DAG", async () => {
    const user = userEvent.setup();
    renderView();

    await user.click(await screen.findByRole("button", { name: "Task task-1" }));
    await user.click(screen.getByRole("button", { name: "Open declared script" }));
    expect(screen.getByText("SELECT old_source")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Update task-2 DAG" }));
    expect(screen.getByText("SELECT old_source")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Update task-1 DAG" }));
    expect(screen.queryByText("SELECT old_source")).not.toBeInTheDocument();
    expect(screen.getByText("no script")).toBeInTheDocument();
  });

  it("loads current transform results when Data sources opens", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTransforms).mockResolvedValue([
      {
        transformId: "transform-1",
        name: "resolve_accounts",
        status: "succeeded",
        rowCount: 12,
        bytes: 5718,
        semanticHash: "semantic-1",
        finishedAt: "2026-12-09T11:50:36.993Z",
      } as TransformRecord,
    ]);
    renderView();

    await user.click(screen.getByRole("button", { name: "Data sources" }));

    expect(await screen.findByText("Generated files（1）")).toBeInTheDocument();
    expect(screen.getByText("resolve_accounts")).toBeInTheDocument();
  });

  it("opens the preview panel when a transformed file is clicked", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTransforms).mockResolvedValue([
      {
        transformId: "transform-1",
        name: "resolve_accounts",
        status: "succeeded",
        rowCount: 12,
        bytes: 5718,
        semanticHash: "semantic-1",
        finishedAt: "2026-12-09T11:50:36.993Z",
      } as TransformRecord,
    ]);
    renderView();

    await user.click(screen.getByRole("button", { name: "Data sources" }));
    await user.click(await screen.findByRole("button", { name: /resolve_accounts/ }));

    expect(api.datasetPreview).toHaveBeenCalledWith({
      kind: "transformResult",
      transformId: "transform-1",
      semanticHash: "semantic-1",
    });
    expect(await screen.findByText("Preview panel")).toBeInTheDocument();
  });

  it("refreshes tasks after creating an example in the current project", async () => {
    const user = userEvent.setup();
    const { props } = renderView();
    props.onCreateProject.mockResolvedValue(null);

    expect(screen.getByText("tasks revision: 0")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Create example" }));

    expect(await screen.findByText("tasks revision: 1")).toBeInTheDocument();
    expect(props.onCreateProject).toHaveBeenCalledWith("example01", "example01");
  });

  it("forwards project removal and projects root changes", async () => {
    const user = userEvent.setup();
    const { props } = renderView();
    props.onRemoveProject.mockResolvedValue(null);
    await user.click(screen.getByRole("button", { name: "Remove project" }));
    expect(props.onRemoveProject).toHaveBeenCalledWith("/project");

    const rootView = renderView(null, "general");
    await user.click(screen.getByRole("button", { name: "Change projects root" }));
    expect(rootView.props.onSetProjectsRoot).toHaveBeenCalledWith("/new/root");
  });
});
