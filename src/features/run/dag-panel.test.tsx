import { act, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagGraphDto, TaskRunDto } from "@/lib/bindings";

import { DagPanel } from "./dag-panel";
import { TaskRunsPanel } from "./task-runs-panel";

vi.mock("@/lib/api", () => ({
  api: {
    listTaskRunsByTask: vi.fn(),
    taskRunStart: vi.fn(),
    taskRunNext: vi.fn(),
    taskRunAbort: vi.fn(),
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
    dagHash: "graph-hash-a",
    nodes: nodeIds.map((nodeId) => ({ nodeId, kind: "transform", label: `Step ${nodeId}` })),
    edges: nodeIds.slice(1).map((nodeId, index) => ({ fromNode: nodeIds[index], toNode: nodeId })),
    resources: {
      datasets: [
        {
          nodeId: "a",
          name: "accounts",
          role: "input",
          datasetRef: { kind: "importedFile", importedFileId: "billing-accounts", sha256: "abc123" },
        },
      ],
      scripts: [
        {
          nodeId: "a",
          name: "format-phone-us",
          language: "sql",
          code: "COPY (SELECT phone FROM accounts) TO '/work/output.parquet' (FORMAT PARQUET)",
          path: null,
        },
      ],
      connections: [],
    },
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

function renderPanel(taskId = "task-1", confirmationRequired = false) {
  const onConfirmDag = vi.fn().mockResolvedValue(undefined);
  const onRunStarted = vi.fn();

  function Harness({ id }: { id: string }) {
    return (
      <DagPanel
        taskId={id}
        graph={graph(id === "task-1" ? ["a", "b"] : ["c"])}
        confirmationRequired={confirmationRequired}
        onConfirmDag={onConfirmDag}
        onRunStarted={onRunStarted}
        disabled={false}
      />
    );
  }

  const result = render(
    <LocaleProvider locale="english">
      <Harness id={taskId} />
    </LocaleProvider>,
  );
  return {
    ...result,
    onConfirmDag,
    onRunStarted,
    selectTask: (next: string) =>
      result.rerender(
        <LocaleProvider locale="english">
          <Harness id={next} />
        </LocaleProvider>,
      ),
  };
}

function renderRuns(taskId = "task-1", initialRunId: string | null = null) {
  const onCompareRuns = vi.fn();
  function Harness({ id }: { id: string }) {
    const [runId, setRunId] = useState<string | null>(initialRunId);
    return (
      <TaskRunsPanel
        taskId={id}
        graph={graph(id === "task-1" ? ["a", "b"] : ["c"])}
        runId={runId}
        onSelectRun={setRunId}
        disabled={false}
        onDone={vi.fn()}
        onCompareRuns={onCompareRuns}
      />
    );
  }

  const result = render(
    <LocaleProvider locale="english">
      <Harness id={taskId} />
    </LocaleProvider>,
  );
  return {
    ...result,
    onCompareRuns,
    selectTask: (next: string) =>
      result.rerender(
        <LocaleProvider locale="english">
          <Harness id={next} />
        </LocaleProvider>,
      ),
  };
}

describe("DAG definition and task runs", () => {
  beforeEach(() => {
    vi.mocked(api.listTaskRunsByTask).mockReset().mockResolvedValue([]);
    vi.mocked(api.taskRunStart).mockReset();
    vi.mocked(api.taskRunNext).mockReset();
    vi.mocked(api.taskRunAbort).mockReset();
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

  it("omits node status from the task's DAG definition", async () => {
    const user = userEvent.setup();
    renderPanel();

    await user.click(await screen.findByRole("button", { name: "a" }));

    expect(screen.getByText("in: — · out: b")).toBeInTheDocument();
    expect(screen.queryByText("Pending")).not.toBeInTheDocument();
  });

  it("shows node status inside a run's DAG", async () => {
    vi.mocked(api.listTaskRunsByTask).mockResolvedValue([taskRun("run-new")]);
    const user = userEvent.setup();
    renderRuns();

    await user.click(await screen.findByTestId("task-run-run-new"));
    await user.click(await screen.findByRole("button", { name: "a" }));

    expect(screen.getByText("Pending")).toBeInTheDocument();
  });

  it("shows the selected transform's complete source and declared DatasetRef inputs", async () => {
    const user = userEvent.setup();
    renderPanel();

    await user.click(await screen.findByRole("button", { name: "a" }));

    expect(document.querySelector("pre")?.textContent).toBe(
      "COPY (SELECT phone FROM accounts) TO '/work/output.parquet' (FORMAT PARQUET)",
    );
    expect(screen.getByText(/billing-accounts/)).toHaveTextContent('"importedFileId":"billing-accounts"');
  });

  it("ignores a previous task run response that arrives after the current task", async () => {
    const staleRuns = deferred<TaskRunDto[]>();
    vi.mocked(api.listTaskRunsByTask).mockImplementation((taskId: string) =>
      taskId === "task-1" ? staleRuns.promise : Promise.resolve([taskRun("task-2-run")]),
    );
    const { selectTask } = renderRuns();

    selectTask("task-2");
    expect(await screen.findByTestId("task-run-task-2-run")).toBeInTheDocument();

    await act(async () => {
      staleRuns.resolve([taskRun("task-1-run")]);
      await staleRuns.promise;
    });

    expect(screen.getByTestId("task-run-task-2-run")).toBeInTheDocument();
    expect(screen.queryByTestId("task-run-task-1-run")).not.toBeInTheDocument();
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

  it("shows the run list before selection and keeps lineage scoped to the selected run", async () => {
    const user = userEvent.setup();
    vi.mocked(api.listTaskRunsByTask).mockResolvedValue([taskRun("run-new"), taskRun("run-old")]);
    renderRuns();

    expect(await screen.findByTestId("task-run-run-new")).toBeInTheDocument();
    expect(screen.queryByText("Selected run")).not.toBeInTheDocument();

    await user.click(screen.getByTestId("task-run-run-new"));
    await user.click(screen.getByRole("button", { name: "Lineage" }));
    expect(screen.getByText("Lineage for run-new")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Back" }));
    await user.click(screen.getByTestId("task-run-run-old"));
    await user.click(screen.getByRole("button", { name: "Lineage" }));
    expect(screen.getByText("Lineage for run-old")).toBeInTheDocument();
    expect(screen.queryByText("Lineage for run-new")).not.toBeInTheDocument();
  });

  it("compares exactly two selected runs with the earlier run on the left", async () => {
    const user = userEvent.setup();
    const earlier = { ...taskRun("run-old"), startedAt: "2026-12-08T00:00:00Z" };
    const later = { ...taskRun("run-new"), startedAt: "2026-12-09T00:00:00Z" };
    vi.mocked(api.listTaskRunsByTask).mockResolvedValue([later, earlier]);
    const { onCompareRuns } = renderRuns();

    const compare = await screen.findByRole("button", { name: "Compare" });
    expect(compare).toBeDisabled();
    await user.click(screen.getByLabelText("Select run for comparison: run-new"));
    await user.click(screen.getByLabelText("Select run for comparison: run-old"));
    expect(compare).toBeEnabled();
    await user.click(compare);

    expect(onCompareRuns).toHaveBeenCalledWith({ leftRunId: "run-old", rightRunId: "run-new" });
  });

  it("starts a run directly from the DAG definition", async () => {
    const user = userEvent.setup();
    const nextRun = taskRun("run-new");
    vi.mocked(api.taskRunStart).mockResolvedValue(nextRun);
    const { onRunStarted } = renderPanel();

    await user.click(await screen.findByRole("button", { name: "Run all" }));

    await waitFor(() => expect(onRunStarted).toHaveBeenCalledWith(nextRun));
    expect(api.taskRunStart).toHaveBeenCalledWith("task-1", "full");
    expect(screen.queryByRole("heading", { name: "Runs" })).not.toBeInTheDocument();
  });

  it("disables new runs and confirms the stored DAG while the description is stale", async () => {
    const user = userEvent.setup();
    const { onConfirmDag } = renderPanel("task-1", true);
    await screen.findByRole("button", { name: "a" });

    expect(screen.getByRole("button", { name: "Run all" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Run stepwise" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Confirm current DAG" }));
    expect(onConfirmDag).toHaveBeenCalledTimes(1);
  });
});
