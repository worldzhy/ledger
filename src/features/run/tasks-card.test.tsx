import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { TaskDto } from "@/lib/bindings";

import { TasksCard } from "./tasks-card";

vi.mock("@/lib/api", () => ({
  api: {
    listTasks: vi.fn(),
    updateTaskStatus: vi.fn(),
    setTaskPinned: vi.fn(),
    deleteTask: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

vi.mock("@/features/run/task-approval-panel", () => ({
  TaskApprovalPanel: ({ taskId }: { taskId: string }) => <div data-testid="task-approval-panel">{taskId}</div>,
}));

vi.mock("@/features/run/dag-panel", () => ({
  DagPanel: ({ taskId }: { taskId: string }) => <div data-testid="dag-panel">{taskId}</div>,
}));

import { api } from "@/lib/api";

function task(overrides: Partial<TaskDto> = {}): TaskDto {
  return {
    taskId: "task-1",
    name: "Reconcile accounts",
    command: "",
    network: "offline",
    originRunId: "run-1",
    provenance: JSON.stringify({ sessionId: "session-1" }),
    status: "deliverable",
    pinned: false,
    createdAt: "2026-12-07T09:30:00Z",
    ...overrides,
  };
}

function renderTasks(onOpenSession = vi.fn()) {
  const result = render(
    <LocaleProvider locale="english">
      <TasksCard
        projectDir="/project"
        disabled={false}
        onOpenSession={onOpenSession}
        onOpenScript={() => undefined}
        onPreviewDataset={() => undefined}
      />
    </LocaleProvider>,
  );
  return { ...result, onOpenSession };
}

describe("TasksCard", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset();
    vi.mocked(api.updateTaskStatus).mockReset();
    vi.mocked(api.setTaskPinned).mockReset();
    vi.mocked(api.deleteTask).mockReset();
  });

  it("opens the bound session from the task body", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    const user = userEvent.setup();
    const { onOpenSession } = renderTasks();

    await user.click(await screen.findByRole("button", { name: /^Reconcile accounts/ }));

    expect(onOpenSession).toHaveBeenCalledWith("session-1");
  });

  it("expands execution in place without opening the session", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    const user = userEvent.setup();
    const { onOpenSession } = renderTasks();

    await user.click(await screen.findByRole("button", { name: "Execute「Reconcile accounts」" }));

    expect(screen.getByTestId("task-approval-panel")).toHaveTextContent("task-1");
    expect(screen.getByTestId("dag-panel")).toHaveTextContent("task-1");
    expect(onOpenSession).not.toHaveBeenCalled();
  });

  it("archives and deletes from the secondary action disclosure", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    vi.mocked(api.updateTaskStatus).mockResolvedValue(task({ status: "archived" }));
    vi.mocked(api.deleteTask).mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderTasks();

    const moreActions = await screen.findByRole("button", { name: "More task actions「Reconcile accounts」" });
    await user.click(moreActions);
    await user.click(screen.getByRole("button", { name: "Archive" }));

    await waitFor(() => expect(api.updateTaskStatus).toHaveBeenCalledWith("task-1", "archived"));
    await user.click(moreActions);
    await user.click(screen.getByRole("button", { name: "Delete task" }));

    await waitFor(() => expect(api.deleteTask).toHaveBeenCalledWith("task-1"));
  });

  it("separates pinned and unpinned tasks without changing their order", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([
      task({ taskId: "task-1", name: "First regular" }),
      task({ taskId: "task-2", name: "Pinned report", pinned: true }),
      task({ taskId: "task-3", name: "Second regular" }),
    ]);
    renderTasks();

    const pinned = await screen.findByRole("region", { name: "Pinned tasks" });
    const regular = screen.getByRole("region", { name: "Tasks" });
    expect(within(pinned).getByText("Pinned report")).toBeInTheDocument();
    expect(within(pinned).queryByText("First regular")).not.toBeInTheDocument();
    expect(within(regular).queryByText("Pinned report")).not.toBeInTheDocument();
    expect(within(regular).getByText("First regular")).toBeInTheDocument();
    expect(within(regular).getByText("Second regular")).toBeInTheDocument();
  });

  it("pins and unpins through the API and refreshes the sections", async () => {
    vi.mocked(api.listTasks)
      .mockResolvedValueOnce([task()])
      .mockResolvedValueOnce([task({ pinned: true })])
      .mockResolvedValueOnce([task()]);
    vi.mocked(api.setTaskPinned).mockImplementation((_taskId, pinned) => Promise.resolve(task({ pinned })));
    const user = userEvent.setup();
    renderTasks();

    const moreActions = await screen.findByRole("button", { name: "More task actions「Reconcile accounts」" });
    await user.click(moreActions);
    await user.click(screen.getByRole("button", { name: "Pin" }));
    await waitFor(() => expect(api.setTaskPinned).toHaveBeenCalledWith("task-1", true));
    await within(screen.getByRole("region", { name: "Pinned tasks" })).findByText("Reconcile accounts");

    await user.click(screen.getByRole("button", { name: "More task actions「Reconcile accounts」" }));
    await user.click(await screen.findByRole("button", { name: "Unpin" }));
    await waitFor(() => expect(api.setTaskPinned).toHaveBeenCalledWith("task-1", false));
    expect(api.listTasks).toHaveBeenCalledTimes(3);
  });

  it("renders both empty sections", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([]);
    renderTasks();

    expect(await screen.findByText("No saved tasks yet.")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Pinned tasks" })).toBeInTheDocument();
    expect(screen.getByText("No pinned tasks")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Tasks" })).toBeInTheDocument();
    expect(screen.queryByRole("list")).not.toBeInTheDocument();
  });

  it("does not make a task without a session navigable", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task({ provenance: null, status: "archived" })]);
    renderTasks();

    const name = await screen.findByText("Reconcile accounts");
    expect(name.closest("button")).toBeNull();
    const moreActions = screen.getByRole("button", { name: "More task actions「Reconcile accounts」" });
    await userEvent.click(moreActions);
    expect(screen.queryByRole("button", { name: "Pin" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Delete task" })).toBeInTheDocument();
  });
});
