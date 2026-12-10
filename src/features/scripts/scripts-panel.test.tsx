import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DagGraphDto, TaskDto } from "@/lib/bindings";
import type { TransformRecord } from "@/lib/generated";

import { ScriptsPanel } from "./scripts-panel";

vi.mock("@/lib/api", () => ({
  api: {
    listTasks: vi.fn(),
    listTransforms: vi.fn(),
    listTransformScripts: vi.fn(),
    taskGraph: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

const task: TaskDto = {
  taskId: "task-1",
  name: "Monthly report",
  command: "",
  network: "offline",
  originRunId: "",
  provenance: null,
  description: "# Monthly report",
  descriptionRevision: 0,
  dagDescriptionRevision: 0,
  status: "deliverable",
  pinned: false,
  createdAt: "2026-12-08T00:00:00Z",
};

const graph: DagGraphDto = {
  dagHash: "graph-hash-a",
  nodes: [],
  edges: [],
  resources: {
    datasets: [],
    scripts: [
      {
        nodeId: "transform-1",
        name: "summarize-orders",
        language: "sql",
        code: "SELECT customer_id, SUM(amount) FROM orders GROUP BY customer_id",
        path: null,
      },
    ],
    connections: [],
  },
};

const adhoc: TransformRecord = {
  transformId: "transform-adhoc",
  name: "adhoc",
  kind: "adhoc",
  nodeId: null,
  parentRunId: null,
  implementation: "SELECT 42 AS answer",
  scriptHash: "0123456789abcdef",
  inputs: [],
  semanticHash: "semantic-hash",
  requiresReview: false,
  reviewableColumns: [],
  status: "succeeded",
  errorCode: null,
  rowCount: 1,
  initiatedBy: { kind: "manual" },
  startedAt: "2026-12-08T01:00:00Z",
  finishedAt: "2026-12-08T01:00:01Z",
};

function renderPanel(onOpenScript = vi.fn()) {
  render(
    <LocaleProvider locale="english">
      <ScriptsPanel projectDir="/project" refreshKey={0} onOpenScript={onOpenScript} />
    </LocaleProvider>,
  );
  return onOpenScript;
}

describe("ScriptsPanel", () => {
  beforeEach(() => {
    vi.mocked(api.listTasks).mockReset().mockResolvedValue([task]);
    vi.mocked(api.listTransforms).mockReset().mockResolvedValue([adhoc]);
    vi.mocked(api.listTransformScripts).mockReset().mockResolvedValue([]);
    vi.mocked(api.taskGraph).mockReset().mockResolvedValue(graph);
  });

  it("lists declared and ad hoc scripts and opens the full selection", async () => {
    const onOpenScript = renderPanel();

    await userEvent.click(await screen.findByRole("button", { name: /summarize-orders/ }));
    expect(onOpenScript).toHaveBeenCalledWith({
      kind: "declared",
      taskId: "task-1",
      taskName: "Monthly report",
      script: graph.resources.scripts[0],
    });

    await userEvent.click(screen.getByRole("button", { name: /^adhoc/ }));
    expect(onOpenScript).toHaveBeenLastCalledWith({ kind: "adhoc", record: adhoc });
  });

  it("searches task metadata and full code", async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole("button", { name: /summarize-orders/ });

    await user.type(screen.getByRole("textbox", { name: "Search scripts" }), "Monthly report");
    expect(screen.getByRole("button", { name: /summarize-orders/ })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^adhoc/ })).not.toBeInTheDocument();

    await user.clear(screen.getByRole("textbox", { name: "Search scripts" }));
    await user.type(screen.getByRole("textbox", { name: "Search scripts" }), "42 AS answer");
    expect(screen.queryByRole("button", { name: /summarize-orders/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^adhoc/ })).toBeInTheDocument();
  });
});
