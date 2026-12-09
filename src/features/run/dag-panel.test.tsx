import { act, render, screen } from "@testing-library/react";
import { useState } from "react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagGraphDto, TaskRunDto } from "@/lib/bindings";

import { DagPanel } from "./dag-panel";

vi.mock("@/lib/api", () => ({
  api: {
    taskGraph: vi.fn(),
    listTaskRunsByTask: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

vi.mock("./trace-card", () => ({
  TraceCard: ({ taskRunId }: { taskRunId: string }) => <div>Lineage for {taskRunId}</div>,
}));

// The real canvas needs measured DOM boxes that jsdom cannot provide; render
// the controlled nodes as plain buttons so selection behavior stays testable.
vi.mock("@xyflow/react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@xyflow/react")>();
  return {
    ...actual,
    ReactFlow: ({ nodes, onNodeClick, onNodesChange }: Record<string, any>) => (
      <div>
        {nodes.map((node: any) => (
          <button
            key={node.id}
            data-dimmed={node.data.dimmed}
            data-selected={node.selected}
            onClick={() => onNodeClick(null, node)}
          >
            {node.id}
          </button>
        ))}
        <button
          data-testid="keyboard-select"
          onClick={() => onNodesChange?.([{ type: "select", id: nodes[0]?.id, selected: true }])}
        />
        <button
          data-testid="keyboard-deselect"
          onClick={() => onNodesChange?.([{ type: "select", id: nodes[0]?.id, selected: false }])}
        />
      </div>
    ),
    useReactFlow: () => ({ fitView: vi.fn(), zoomIn: vi.fn(), zoomOut: vi.fn() }),
    Panel: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
    Background: () => null,
  };
});

vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    unobserve() {}
    disconnect() {}
  },
);

import { api } from "@/lib/api";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function graph(nodeIds: string[]): DagGraphDto {
  return {
    nodes: nodeIds.map((nodeId) => ({ nodeId, kind: "transform", label: `Step ${nodeId}` })),
    edges: nodeIds.slice(1).map((nodeId, index) => ({ fromNode: nodeIds[index], toNode: nodeId })),
    resources: { datasets: [], scripts: [], connections: [] },
  } as DagGraphDto;
}

function taskRun(taskRunId: string, phase = "deliverable"): TaskRunDto {
  return {
    taskRunId,
    taskId: "task-1",
    phase,
    status: "completed",
    startedAt: `2026-12-09T00:00:0${phase === "deliverable" ? "1" : "2"}Z`,
    finishedAt: "2026-12-09T00:01:00Z",
    errorCode: null,
    writtenRows: 10,
    plan: null,
    approvedRowImpact: null,
    sourceRef: null,
    dagProgress: null,
    deliverables: [],
  };
}

function renderPanel(taskId = "task-1", initialRunId: string | null = null) {
  const props = {
    taskName: "Task",
    disabled: false,
    onDone: vi.fn(),
    onOpenScript: vi.fn(),
    onPreviewDataset: vi.fn(),
  };

  function Harness({ id }: { id: string }) {
    const [runId, setRunId] = useState<string | null>(initialRunId);
    return <DagPanel taskId={id} runId={runId} onSelectRun={setRunId} {...props} />;
  }

  const result = render(
    <LocaleProvider locale="english">
      <Harness id={taskId} />
    </LocaleProvider>,
  );
  return {
    ...result,
    selectTask: (next: string) =>
      result.rerender(
        <LocaleProvider locale="english">
          <Harness id={next} />
        </LocaleProvider>,
      ),
  };
}

describe("DagPanel selection", () => {
  beforeEach(() => {
    vi.mocked(api.taskGraph).mockReset();
    vi.mocked(api.listTaskRunsByTask).mockReset();
    vi.mocked(api.listTaskRunsByTask).mockResolvedValue([]);
    vi.mocked(api.taskGraph).mockImplementation((taskId: string) =>
      Promise.resolve(graph(taskId === "task-1" ? ["a", "b"] : ["c"])),
    );
  });

  it("clears the selection when the task changes", async () => {
    const user = userEvent.setup();
    const { selectTask } = renderPanel();

    await user.click(await screen.findByRole("button", { name: "a" }));
    expect(screen.getByText("in: — · out: b")).toBeInTheDocument();

    selectTask("task-2");
    await screen.findByRole("button", { name: "c" });

    expect(screen.queryByText("in: — · out: b")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "c" })).toHaveAttribute("data-dimmed", "false");
  });

  it("ignores a previous task response that arrives after the current task", async () => {
    const staleGraph = deferred<DagGraphDto>();
    const staleRuns = deferred<TaskRunDto[]>();
    vi.mocked(api.taskGraph).mockImplementation((taskId: string) =>
      taskId === "task-1" ? staleGraph.promise : Promise.resolve(graph(["c"])),
    );
    vi.mocked(api.listTaskRunsByTask).mockImplementation((taskId: string) =>
      taskId === "task-1" ? staleRuns.promise : Promise.resolve([taskRun("task-2-run")]),
    );
    const { selectTask } = renderPanel();

    selectTask("task-2");
    expect(await screen.findByText("task-2-run")).toBeInTheDocument();

    await act(async () => {
      staleGraph.resolve(graph(["a", "b"]));
      staleRuns.resolve([taskRun("task-1-run")]);
      await Promise.all([staleGraph.promise, staleRuns.promise]);
    });

    expect(screen.getByText("task-2-run")).toBeInTheDocument();
    expect(screen.queryByText("task-1-run")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "c" })).toBeInTheDocument();
  });

  it("applies keyboard selection changes to the controlled state", async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole("button", { name: "a" });

    await user.click(screen.getByTestId("keyboard-select"));
    expect(screen.getByText("in: — · out: b")).toBeInTheDocument();

    await user.click(screen.getByTestId("keyboard-deselect"));
    expect(screen.queryByText("in: — · out: b")).not.toBeInTheDocument();
  });

  it("keeps lineage scoped to the selected task run", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTaskRunsByTask).mockResolvedValue([taskRun("run-new"), taskRun("run-old")]);
    renderPanel();

    expect(await screen.findByText("run-new")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Lineage" }));
    expect(screen.getByText("Lineage for run-new")).toBeInTheDocument();

    await user.click(screen.getByTestId("task-run-run-old"));
    expect(screen.getByText("Lineage for run-old")).toBeInTheDocument();
    expect(screen.queryByText("Lineage for run-new")).not.toBeInTheDocument();
  });
});
