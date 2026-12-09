import { act, renderHook, waitFor } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { TaskDto } from "@/lib/bindings";

import { useDeliverableTasks } from "./use-deliverable-tasks";

vi.mock("@/lib/api", () => ({
  api: { listTasks: vi.fn() },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

function task(taskId: string, status = "deliverable"): TaskDto {
  return {
    taskId,
    name: `Task ${taskId}`,
    command: "",
    network: "offline",
    originRunId: "run-1",
    provenance: null,
    status,
    pinned: false,
    createdAt: "2026-12-07T09:30:00Z",
  } as TaskDto;
}

function renderSelection(hasProject = true) {
  return renderHook(() => {
    const [taskId, setTaskId] = useState<string | null>(null);
    const hook = useDeliverableTasks(taskId, setTaskId, 0, hasProject);
    return { taskId, setTaskId, ...hook };
  });
}

describe("useDeliverableTasks", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset();
  });

  it("does not query tasks without an active project", () => {
    const { result } = renderSelection(false);

    expect(api.listTasks).not.toHaveBeenCalled();
    expect(result.current.taskId).toBeNull();
    expect(result.current.tasks).toEqual([]);
    expect(result.current.error).toBeNull();
  });

  it("falls back to the newest deliverable task when nothing is selected", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task("task-1"), task("task-2", "archived")]);
    const { result } = renderSelection();

    await waitFor(() => expect(result.current.taskId).toBe("task-1"));
    expect(result.current.tasks.map((task) => task.taskId)).toEqual(["task-1"]);
  });

  it("keeps a selected archived task available for run-history deep links", async () => {
    vi.mocked(api.listTasks).mockResolvedValue([task("task-1"), task("task-2", "archived")]);
    const { result } = renderSelection();

    act(() => result.current.setTaskId("task-2"));
    await waitFor(() => expect(result.current.tasks.map((task) => task.taskId)).toEqual(["task-1", "task-2"]));
    expect(result.current.taskId).toBe("task-2");
  });

  it("keeps a selection made while the list was still loading", async () => {
    let resolveList: (rows: TaskDto[]) => void = () => undefined;
    vi.mocked(api.listTasks).mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveList = resolve;
        }),
    );
    const { result } = renderSelection();

    // The user picks a task before the in-flight list resolves.
    act(() => result.current.setTaskId("task-2"));
    await act(async () => resolveList([task("task-1"), task("task-2")]));

    expect(result.current.taskId).toBe("task-2");
  });
});
