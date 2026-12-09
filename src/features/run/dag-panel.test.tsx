import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagGraphDto } from "@/lib/bindings";

import { DagPanel } from "./dag-panel";

vi.mock("@/lib/api", () => ({
  api: {
    taskGraph: vi.fn(),
    listTaskRunsByTask: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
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

function graph(nodeIds: string[]): DagGraphDto {
  return {
    nodes: nodeIds.map((nodeId) => ({ nodeId, kind: "transform", label: `Step ${nodeId}` })),
    edges: nodeIds.slice(1).map((nodeId, index) => ({ fromNode: nodeIds[index], toNode: nodeId })),
    resources: { datasets: [], scripts: [], connections: [] },
  } as DagGraphDto;
}

function renderPanel(taskId = "task-1") {
  const props = {
    taskName: "Task",
    disabled: false,
    onDone: vi.fn(),
    onOpenScript: vi.fn(),
    onPreviewDataset: vi.fn(),
  };
  const result = render(
    <LocaleProvider locale="english">
      <DagPanel taskId={taskId} {...props} />
    </LocaleProvider>,
  );
  return {
    ...result,
    selectTask: (next: string) =>
      result.rerender(
        <LocaleProvider locale="english">
          <DagPanel taskId={next} {...props} />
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

  it("applies keyboard selection changes to the controlled state", async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole("button", { name: "a" });

    await user.click(screen.getByTestId("keyboard-select"));
    expect(screen.getByText("in: — · out: b")).toBeInTheDocument();

    await user.click(screen.getByTestId("keyboard-deselect"));
    expect(screen.queryByText("in: — · out: b")).not.toBeInTheDocument();
  });
});
