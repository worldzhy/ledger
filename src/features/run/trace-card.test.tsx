import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { TraceGraph, TransformRecord } from "@/lib/generated";

import { TraceCard } from "./trace-card";

vi.mock("@/lib/api", () => ({
  api: {
    taskRunTraceGraph: vi.fn(),
    listTransforms: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

function record(transformId: string, name: string, parentRunId: string): TransformRecord {
  return {
    transformId,
    name,
    parentRunId,
    status: "succeeded",
    startedAt: "2026-12-09T00:00:00Z",
    rowCount: 1,
    resultHash: `${transformId}-result-hash`,
    evidenceHash: null,
  } as TransformRecord;
}

const graph: TraceGraph = {
  nodes: [
    { id: "transform:current", kind: "transform", label: "current", detail: "succeeded" },
    { id: "transform:upstream", kind: "transform", label: "upstream", detail: "succeeded" },
  ],
  edges: [
    {
      from: "transform:upstream",
      to: "transform:current",
      kind: "consumed",
      detail: "upstream input",
    },
  ],
};

describe("TraceCard", () => {
  beforeEach(() => {
    vi.mocked(api.taskRunTraceGraph).mockReset().mockResolvedValue(graph);
    vi.mocked(api.listTransforms)
      .mockReset()
      .mockResolvedValue([record("current", "current", "run-1"), record("upstream", "upstream", "old-run")]);
  });

  it("requests the selected run and renders ancestors only as inputs", async () => {
    render(
      <LocaleProvider locale="english">
        <TraceCard taskRunId="run-1" />
      </LocaleProvider>,
    );

    expect(await screen.findAllByText("current")).not.toHaveLength(0);
    expect(api.taskRunTraceGraph).toHaveBeenCalledWith("run-1");
    expect(screen.getAllByText("upstream")).not.toHaveLength(0);
    expect(document.querySelectorAll("article")).toHaveLength(1);
    expect(screen.queryByText("Executing run")).not.toBeInTheDocument();
  });
});
