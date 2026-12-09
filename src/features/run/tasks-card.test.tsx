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

import { api } from "@/lib/api";

function task(overrides: Partial<TaskDto> = {}): TaskDto {
  return {
    taskId: "task-1",
    name: "Reconcile accounts",
    command: "",
    network: "offline",
    originRunId: "run-1",
    provenance: JSON.stringify({ sessionId: "session-1" }),
    description: "# Reconcile accounts",
    descriptionRevision: 0,
    dagDescriptionRevision: 0,
    status: "deliverable",
    pinned: false,
    createdAt: "2026-12-07T09:30:00Z",
    ...overrides,
  };
}

function renderTasks(onOpenTask = vi.fn(), selectedTaskId: string | null = null) {
  const result = render(
    <LocaleProvider locale="english">
      <TasksCard projectDir="/project" disabled={false} selectedTaskId={selectedTaskId} onOpenTask={onOpenTask} />
    </LocaleProvider>,
  );
  return { ...result, onOpenTask };
}

describe("TasksCard", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset();
    vi.mocked(api.updateTaskStatus).mockReset();
    vi.mocked(api.setTaskPinned).mockReset();
    vi.mocked(api.deleteTask).mockReset();
  });

  it("opens the task details from the task body", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    const user = userEvent.setup();
    const { onOpenTask } = renderTasks();

    await user.click(await screen.findByRole("button", { name: /^Reconcile accounts/ }));

    expect(onOpenTask).toHaveBeenCalledWith("task-1");
  });

  it("does not render a separate execute action", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    renderTasks();

    await screen.findByText("Reconcile accounts");
    expect(screen.queryByRole("button", { name: "Execute「Reconcile accounts」" })).not.toBeInTheDocument();
  });

  it("archives and deletes from the action menu", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task()]);
    vi.mocked(api.updateTaskStatus).mockResolvedValue(task({ status: "archived" }));
    vi.mocked(api.deleteTask).mockResolvedValue(undefined);
    const user = userEvent.setup();
    renderTasks();

    const moreActions = await screen.findByRole("button", { name: "More task actions「Reconcile accounts」" });
    await user.click(moreActions);
    expect(screen.getByRole("menu", { name: "More task actions「Reconcile accounts」" })).toBeInTheDocument();
    await user.click(screen.getByRole("menuitem", { name: "Archive" }));

    await waitFor(() => expect(api.updateTaskStatus).toHaveBeenCalledWith("task-1", "archived"));
    await user.click(moreActions);
    await user.click(screen.getByRole("menuitem", { name: "Delete task" }));

    await waitFor(() => expect(api.deleteTask).toHaveBeenCalledWith("task-1"));
  });

  it("separates pinned and unpinned tasks without changing their order", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([
      task({ taskId: "task-1", name: "First regular" }),
      task({ taskId: "task-2", name: "Pinned report", pinned: true }),
      task({ taskId: "task-3", name: "Second regular" }),
    ]);
    renderTasks();

    const pinned = await screen.findByRole("region", { name: "Pinned" });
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
    await user.click(screen.getByRole("menuitem", { name: "Pin" }));
    await waitFor(() => expect(api.setTaskPinned).toHaveBeenCalledWith("task-1", true));
    await within(screen.getByRole("region", { name: "Pinned" })).findByText("Reconcile accounts");

    await user.click(screen.getByRole("button", { name: "More task actions「Reconcile accounts」" }));
    await user.click(await screen.findByRole("menuitem", { name: "Unpin" }));
    await waitFor(() => expect(api.setTaskPinned).toHaveBeenCalledWith("task-1", false));
    expect(api.listTasks).toHaveBeenCalledTimes(3);
  });

  it("omits the pinned section when no tasks are pinned", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([]);
    renderTasks();

    expect(await screen.findByText("No saved tasks yet.")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Pinned" })).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Tasks" })).toBeInTheDocument();
    expect(screen.queryByRole("list")).not.toBeInTheDocument();
  });

  it("marks the task selected by the parent as current", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task(), task({ taskId: "task-2", name: "Second task" })]);
    renderTasks(vi.fn(), "task-2");

    expect(await screen.findByRole("button", { name: /^Second task/ })).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("button", { name: /^Reconcile accounts/ })).not.toHaveAttribute("aria-current");
  });

  it("opens task details without a bound session and limits archived task actions", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task({ provenance: null, status: "archived" })]);
    const user = userEvent.setup();
    const { onOpenTask } = renderTasks();

    await user.click(await screen.findByRole("button", { name: /^Reconcile accounts/ }));
    expect(onOpenTask).toHaveBeenCalledWith("task-1");

    await user.click(screen.getByRole("button", { name: "More task actions「Reconcile accounts」" }));
    expect(screen.queryByRole("menuitem", { name: "Pin" })).not.toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Delete task" })).toBeInTheDocument();
  });
});
