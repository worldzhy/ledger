import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import { api } from "@/lib/api";

import { ConversationView } from "./conversation-view";

vi.mock("@/lib/api", () => ({
  api: {
    listTasks: vi.fn(),
    listTaskRunsByTask: vi.fn(),
    listTransforms: vi.fn(),
    backupList: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));
vi.mock("./use-conversation", () => ({
  useConversation: () => ({
    active: null,
    streaming: false,
    approvals: [],
    records: [],
    capabilitiesRevision: 0,
    draft: "",
    setDraft: vi.fn(),
    error: null,
    clearError: vi.fn(),
    restoreCardOpen: false,
    closeRestoreCard: vi.fn(),
    dataFiles: [],
    diffs: [],
    previewDiff: vi.fn(),
    diffPreview: null,
    clearDiffPreview: vi.fn(),
    diffError: null,
    bottom: { hasMore: false, total: 0, next: vi.fn() },
    locked: false,
    send: vi.fn(),
    decide: vi.fn(),
    importFile: vi.fn(),
    insertReference: vi.fn(),
  }),
}));
vi.mock("./composer", () => ({ Composer: () => null }));
vi.mock("./message-list", () => ({ MessageList: () => null }));
vi.mock("./project-selector", () => ({ ProjectSelector: () => null }));
vi.mock("./task-create-card", () => ({ TaskCreateCard: () => null }));
vi.mock("../settings/project-settings", () => ({ ProjectSettings: () => null }));
vi.mock("../settings/system-settings", () => ({ SystemSettings: () => null, SYSTEM_SECTION_ICONS: {} }));
vi.mock("../run/tasks-card", () => ({
  TasksCard: ({ onOpenDag }: { onOpenDag: (taskId: string) => void }) => (
    <div>
      <button onClick={() => onOpenDag("task-1")}>Task task-1</button>
      <button onClick={() => onOpenDag("task-2")}>Task task-2</button>
    </div>
  ),
}));
vi.mock("../inspector/inspector-panel", () => ({
  InspectorPanel: ({
    tab,
    dag,
  }: {
    tab: string;
    dag: { runId: string | null; onSelectRun: (runId: string) => void };
  }) =>
    tab === "dag" ? (
      <div>
        <span>selected run: {dag.runId ?? "none"}</span>
        <button onClick={() => dag.onSelectRun("run-1")}>select run</button>
      </div>
    ) : null,
}));

function renderView() {
  const props = {
    name: null,
    email: null,
    snapshot: null,
    projectDir: "/project",
    projects: ["/project"],
    disabled: false,
    settingsState: null,
    onSettingsStateChange: vi.fn(),
    onSwitchProject: vi.fn(),
    onCreateProject: vi.fn(),
    onReloadSnapshot: vi.fn(),
    onRefreshSnapshot: vi.fn(),
    onSelectEngine: vi.fn(),
    onPrepareEnvironment: vi.fn(),
  };
  function Harness() {
    const [tab, setTab] = useState<string | null>(null);
    return (
      <LocaleProvider locale="english">
        <ConversationView {...props} inspectorTab={tab} onInspectorTabChange={setTab} />
      </LocaleProvider>
    );
  }
  return render(<Harness />);
}

describe("ConversationView task run selection", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset().mockResolvedValue([]);
    vi.mocked(api.listTaskRunsByTask).mockReset().mockResolvedValue([]);
    vi.mocked(api.listTransforms).mockReset().mockResolvedValue([]);
    vi.mocked(api.backupList).mockReset().mockResolvedValue([]);
  });

  it("preserves the run when reopening a task and resets it when changing tasks", async () => {
    const user = userEvent.setup();
    renderView();

    await user.click(await screen.findByRole("button", { name: "Task task-1" }));
    await user.click(screen.getByRole("button", { name: "select run" }));
    expect(screen.getByText("selected run: run-1")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Task task-1" }));
    expect(screen.getByText("selected run: run-1")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Task task-2" }));
    expect(screen.getByText("selected run: none")).toBeInTheDocument();
  });
});
