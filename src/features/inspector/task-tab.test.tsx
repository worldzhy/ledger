import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagGraphDto, TaskDto, TaskRunDto } from "@/lib/bindings";

import { TaskTab } from "./task-tab";

vi.mock("@/lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/api")>();
  return {
    ...actual,
    api: {
      listTasks: vi.fn(),
      taskGraph: vi.fn(),
      updateTaskDescription: vi.fn(),
      confirmTaskDag: vi.fn(),
    },
  };
});

vi.mock("@/features/run/dag-panel", () => ({
  DagPanel: ({
    graph,
    disabled,
    confirmationRequired,
    onConfirmDag,
    onRunStarted,
  }: {
    graph: DagGraphDto | null;
    disabled: boolean;
    confirmationRequired: boolean;
    onConfirmDag: () => Promise<void>;
    onRunStarted: (run: TaskRunDto) => void;
  }) => (
    <div
      data-testid="dag-panel"
      data-disabled={disabled}
      data-confirmation-required={confirmationRequired}
      data-graph-nodes={graph?.nodes.length ?? -1}
    >
      {graph ? (
        <>
          <button type="button" onClick={() => void onConfirmDag()}>
            Confirm from test
          </button>
          <button type="button" onClick={() => onRunStarted({ taskRunId: "run-1" } as TaskRunDto)}>
            Start from test
          </button>
        </>
      ) : (
        "This task has no finalized DAG yet."
      )}
    </div>
  ),
}));

vi.mock("@/features/run/task-runs-panel", () => ({
  TaskRunsPanel: ({ runId }: { runId: string | null }) => (
    <div data-testid="task-runs-panel">Selected run: {runId ?? "none"}</div>
  ),
}));

import { api } from "@/lib/api";

function task(overrides: Partial<TaskDto> = {}): TaskDto {
  return {
    taskId: "task-1",
    name: "Reconcile accounts",
    command: "",
    network: "offline",
    originRunId: "",
    provenance: null,
    description: "# Goal\n\nReconcile accounts.",
    descriptionRevision: 0,
    dagDescriptionRevision: 0,
    status: "deliverable",
    pinned: false,
    createdAt: "2026-12-09T00:00:00Z",
    ...overrides,
  };
}

function graph(withResources = true): DagGraphDto {
  return {
    dagHash: "graph-hash-a",
    nodes: [{ nodeId: "transform-1", kind: "transform", label: "Transform" }],
    edges: [],
    resources: {
      datasets: withResources ? [{ nodeId: "transform-1", name: "result", role: "output", datasetRef: null }] : [],
      scripts: [],
      connections: [],
    },
  } as DagGraphDto;
}

function renderTaskTab(initialTaskId: string | null = "task-1") {
  const onTasksChanged = vi.fn();
  const onOpenScript = vi.fn();
  const onPreviewDataset = vi.fn();

  function Harness({ revision = 0, openRevision = 0 }: { revision?: number; openRevision?: number }) {
    const [taskId, setTaskId] = useState<string | null>(initialTaskId);
    const [runId, setRunId] = useState<string | null>(null);
    return (
      <LocaleProvider locale="english">
        <button onClick={() => setTaskId("task-1")}>Left select task-1</button>
        <button
          onClick={() => {
            setTaskId("task-2");
            setRunId(null);
          }}
        >
          Left select task-2
        </button>
        <TaskTab
          taskId={taskId}
          runId={runId}
          tasksRevision={revision}
          openRevision={openRevision}
          onSelectTask={setTaskId}
          onSelectRun={setRunId}
          onTasksChanged={onTasksChanged}
          disabled={false}
          onOpenScript={onOpenScript}
          onPreviewDataset={onPreviewDataset}
          onCompareRuns={vi.fn()}
        />
      </LocaleProvider>
    );
  }

  const result = render(<Harness />);
  return {
    ...result,
    onTasksChanged,
    setRevision: (revision: number) => result.rerender(<Harness revision={revision} />),
    reopen: (openRevision: number) => result.rerender(<Harness openRevision={openRevision} />),
  };
}

describe("TaskTab", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset();
    vi.mocked(api.taskGraph).mockReset();
    vi.mocked(api.updateTaskDescription).mockReset();
    vi.mocked(api.confirmTaskDag).mockReset();
    vi.mocked(api.taskGraph).mockResolvedValue(graph());
  });

  it("keeps an exploring task selected and switches between all four views", async () => {
    const user = userEvent.setup();
    const exploring = task({
      taskId: "task-2",
      name: "Exploring task",
      status: "exploring",
      description: "Exploring description",
      dagDescriptionRevision: null,
    });
    vi.mocked(api.listTasks).mockResolvedValue([task(), exploring]);
    const { setRevision } = renderTaskTab();

    await screen.findByTestId("task-description-preview");
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Left select task-2" }));
    expect(screen.getByTestId("task-description-preview")).toHaveTextContent("Exploring description");

    setRevision(1);
    await waitFor(() => expect(api.listTasks).toHaveBeenCalledTimes(2));
    expect(screen.getByTestId("task-description-preview")).toHaveTextContent("Exploring description");

    await user.click(screen.getByRole("button", { name: "DAG" }));
    expect(screen.getByTestId("dag-panel")).toHaveAttribute("data-graph-nodes", "1");
    const graphCalls = vi.mocked(api.taskGraph).mock.calls.length;
    await user.click(screen.getByRole("button", { name: "Runs" }));
    expect(screen.getByTestId("task-runs-panel")).toHaveTextContent("Selected run: none");
    await user.click(screen.getByRole("button", { name: "Resources" }));
    expect(screen.getByText("Related resources")).toBeInTheDocument();
    expect(screen.getByText("result")).toBeInTheDocument();
    expect(api.taskGraph).toHaveBeenCalledTimes(graphCalls);

    await user.click(screen.getByRole("button", { name: "Description" }));
    expect(screen.getByTestId("task-description-preview")).toHaveTextContent("Exploring description");
  });

  it("shows no-DAG and no-resource empty states and keeps archived tasks read-only", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTasks).mockResolvedValue([task({ status: "archived" })]);
    vi.mocked(api.taskGraph).mockResolvedValue(null);
    renderTaskTab();

    expect(await screen.findByText("Archived tasks are read-only.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "DAG" }));
    expect(screen.getByText("This task has no finalized DAG yet.")).toBeInTheDocument();
    expect(screen.getByTestId("dag-panel")).toHaveAttribute("data-disabled", "true");

    await user.click(screen.getByRole("button", { name: "Resources" }));
    expect(screen.getByText(/no finalized DAG, so there are no derived resources/)).toBeInTheDocument();
  });

  it("renders Markdown and GFM without executing raw HTML", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([
      task({
        description:
          "# Goal\n\n- [x] Complete\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n<script>window.injected = true</script>",
      }),
    ]);
    const { container } = renderTaskTab();

    expect(await screen.findByRole("heading", { name: "Goal" })).toBeInTheDocument();
    expect(screen.getByRole("checkbox")).toBeChecked();
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(container.querySelector("script")).toBeNull();
    expect((window as unknown as { injected?: boolean }).injected).toBeUndefined();
  });

  it("preserves a dirty draft across view, task, and reopen navigation", async () => {
    const user = userEvent.setup();
    const second = task({
      taskId: "task-2",
      name: "Second task",
      description: "Second description",
    });
    vi.mocked(api.listTasks).mockResolvedValue([task(), second]);
    const { reopen } = renderTaskTab();

    await user.click(await screen.findByRole("button", { name: "Edit" }));
    const editor = screen.getByRole("textbox", { name: "Task description" });
    await user.clear(editor);
    await user.type(editor, "Unsaved draft");

    for (const view of ["DAG", "Runs", "Resources"]) {
      await user.click(screen.getByRole("button", { name: view }));
      await user.click(screen.getByRole("button", { name: "Description" }));
      expect(screen.getByRole("textbox", { name: "Task description" })).toHaveValue("Unsaved draft");
    }

    await user.click(screen.getByRole("button", { name: "Left select task-2" }));
    expect(screen.getByTestId("task-description-preview")).toHaveTextContent("Second description");
    await user.click(screen.getByRole("button", { name: "Left select task-1" }));
    expect(screen.getByRole("textbox", { name: "Task description" })).toHaveValue("Unsaved draft");

    reopen(1);
    expect(screen.getByRole("textbox", { name: "Task description" })).toHaveValue("Unsaved draft");
  });

  it("preserves a save conflict created while another view is open", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    renderTaskTab();

    await user.click(await screen.findByRole("button", { name: "Edit" }));
    const editor = screen.getByRole("textbox", { name: "Task description" });
    await user.clear(editor);
    await user.type(editor, "Unsaved draft");
    vi.mocked(api.updateTaskDescription).mockRejectedValueOnce({ code: "WRITE_CONFLICT", message: "conflict" });
    vi.mocked(api.listTasks).mockResolvedValue([
      task({ description: "Concurrent update", descriptionRevision: 1, status: "exploring" }),
    ]);

    await user.click(screen.getByRole("button", { name: "Save" }));
    await user.click(screen.getByRole("button", { name: "DAG" }));
    await waitFor(() => expect(api.listTasks).toHaveBeenCalledTimes(2));
    await user.click(screen.getByRole("button", { name: "Description" }));

    expect(await screen.findByText("Latest saved description")).toBeInTheDocument();
    expect(screen.getByText("Concurrent update")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Task description" })).toHaveValue("Unsaved draft");
  });

  it("preserves a dirty draft across agent updates and a save conflict", async () => {
    const user = userEvent.setup();
    const original = task();
    const latest = task({ description: "Agent update", descriptionRevision: 1, status: "exploring" });
    vi.mocked(api.listTasks).mockResolvedValue([original]);
    const { setRevision } = renderTaskTab();

    await user.click(await screen.findByRole("button", { name: "Edit" }));
    const editor = screen.getByRole("textbox", { name: "Task description" });
    await user.clear(editor);
    await user.type(editor, "User draft");

    vi.mocked(api.listTasks).mockResolvedValue([latest]);
    setRevision(1);
    await waitFor(() => expect(api.listTasks).toHaveBeenCalledTimes(2));
    expect(editor).toHaveValue("User draft");

    vi.mocked(api.updateTaskDescription).mockRejectedValueOnce({ code: "WRITE_CONFLICT", message: "conflict" });
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Latest saved description")).toBeInTheDocument();
    expect(screen.getByText("Agent update")).toBeInTheDocument();
    expect(editor).toHaveValue("User draft");
    expect(api.updateTaskDescription).toHaveBeenLastCalledWith("task-1", "User draft", 0);

    vi.mocked(api.updateTaskDescription).mockResolvedValueOnce(
      task({ description: "User draft", descriptionRevision: 2, dagDescriptionRevision: 0, status: "exploring" }),
    );
    await user.click(screen.getByRole("button", { name: "Retry with latest revision" }));
    expect(api.updateTaskDescription).toHaveBeenLastCalledWith("task-1", "User draft", 1);
    expect(await screen.findByTestId("task-description-preview")).toHaveTextContent("User draft");
  });

  it("lets a clean editor follow an external description update", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    const { setRevision } = renderTaskTab();
    await user.click(await screen.findByRole("button", { name: "Edit" }));

    vi.mocked(api.listTasks).mockResolvedValue([task({ description: "Clean agent update", descriptionRevision: 1 })]);
    setRevision(1);
    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Task description" })).toHaveValue("Clean agent update"),
    );
  });

  it("opens the new run after starting it from the DAG view", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    renderTaskTab();

    await user.click(await screen.findByRole("button", { name: "DAG" }));
    await user.click(screen.getByRole("button", { name: "Start from test" }));

    expect(screen.getByTestId("task-runs-panel")).toHaveTextContent("Selected run: run-1");
    expect(screen.queryByTestId("dag-panel")).not.toBeInTheDocument();
  });

  it("confirms the exact displayed DAG hash with the latest description revision", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTasks).mockResolvedValue([
      task({ status: "exploring", descriptionRevision: 2, dagDescriptionRevision: 0 }),
    ]);
    vi.mocked(api.confirmTaskDag).mockResolvedValue(
      task({ status: "deliverable", descriptionRevision: 2, dagDescriptionRevision: 2 }),
    );
    const { onTasksChanged } = renderTaskTab();

    await user.click(await screen.findByRole("button", { name: "DAG" }));
    expect(screen.getByTestId("dag-panel")).toHaveAttribute("data-confirmation-required", "true");
    await user.click(screen.getByRole("button", { name: "Confirm from test" }));

    await waitFor(() => expect(api.confirmTaskDag).toHaveBeenCalledWith("task-1", 2, "graph-hash-a"));
    expect(onTasksChanged).toHaveBeenCalledTimes(1);
  });
});
