import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ArtifactPreview, DiffAttempt, TransformRecord } from "@/lib/generated";

import { RunDiffPanel } from "./run-diff-panel";

vi.mock("@/lib/api", () => ({
  api: {
    listTransforms: vi.fn(),
    datasetPreviewDiff: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

function record(overrides: Partial<TransformRecord> = {}): TransformRecord {
  return {
    transformId: "left-customers",
    taskId: "task-1",
    nodeId: "customers",
    parentRunId: "run-1",
    name: "customers",
    implementation: "SELECT 1",
    scriptHash: "11111111aaaa",
    requiresReview: false,
    reviewableColumns: [],
    inputs: [],
    reviewCounts: { reviewPending: 0, accepted: 0, rejected: 0, resolutionPending: 0, resolved: 0 },
    status: "succeeded",
    semanticHash: "semantic-left-customers",
    initiatedBy: { kind: "manual" },
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:01Z",
    ...overrides,
  };
}

function attempt(diffId = "diff-1"): DiffAttempt {
  return {
    record: {
      diffId,
      left: { kind: "transformResult", transformId: "left-customers", semanticHash: "semantic-left-customers" },
      right: { kind: "transformResult", transformId: "right-customers", semanticHash: "semantic-right-customers" },
      keyColumns: ["order_id"],
      schemaDelta: { leftOnly: [], rightOnly: [] },
      counts: { added: 1, removed: 2, changed: 3, unchanged: 4 },
      resultHash: "result-hash",
      outputHash: "output-hash",
      status: "succeeded",
      initiatedBy: { kind: "manual" },
      startedAt: "2026-01-01T00:00:00Z",
      finishedAt: "2026-01-01T00:00:01Z",
    },
    message: null,
  };
}

function preview(diffId = "diff-1"): ArtifactPreview {
  return {
    path: `diffs/${diffId}/result.parquet`,
    kind: "table",
    bytes: 100,
    truncated: false,
    text: null,
    headers: ["order_id", "_status"],
    rows: [["A-1", "changed"]],
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolver) => {
    resolve = resolver;
  });
  return { promise, resolve };
}

function renderPanel(
  onRunDiff = vi.fn().mockResolvedValue(attempt()),
  comparison = { leftRunId: "run-1", rightRunId: "run-2" },
) {
  const view = render(
    <LocaleProvider locale="english">
      <RunDiffPanel comparison={comparison} onRunDiff={onRunDiff} />
    </LocaleProvider>,
  );
  return { ...view, onRunDiff };
}

describe("RunDiffPanel", () => {
  beforeEach(() => {
    vi.mocked(api.listTransforms).mockReset();
    vi.mocked(api.datasetPreviewDiff).mockReset();
    vi.mocked(api.listTransforms).mockResolvedValue([
      record(),
      record({
        transformId: "right-customers",
        parentRunId: "run-2",
        semanticHash: "semantic-right-customers",
      }),
      record({ transformId: "left-sales", nodeId: "sales", name: "sales", semanticHash: "semantic-left-sales" }),
      record({
        transformId: "right-sales",
        parentRunId: "run-2",
        nodeId: "sales",
        name: "sales",
        semanticHash: "semantic-right-sales",
      }),
      record({ transformId: "left-only", nodeId: "left-only", name: "left-only" }),
      record({ transformId: "right-only", parentRunId: "run-2", nodeId: "right-only", name: "right-only" }),
      record({ transformId: "unfinished", nodeId: "unfinished", status: "failed", semanticHash: undefined }),
      record({ transformId: "right-unfinished", parentRunId: "run-2", nodeId: "unfinished" }),
    ]);
    vi.mocked(api.datasetPreviewDiff).mockImplementation((diffId) => Promise.resolve(preview(diffId)));
  });

  it("automatically compares every pair and recomputes edited keys without a Compare button", async () => {
    const user = userEvent.setup();
    const onRunDiff = vi.fn().mockImplementation((left) => {
      const diffId = left.transformId === "left-customers" ? "diff-customers" : "diff-sales";
      return Promise.resolve(attempt(diffId));
    });
    renderPanel(onRunDiff);

    expect(await screen.findByRole("tab", { name: "customers" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "sales" })).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "left-only" })).not.toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "right-only" })).not.toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "unfinished" })).not.toBeInTheDocument();
    await waitFor(() => expect(onRunDiff).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("button", { name: "Compare" })).not.toBeInTheDocument();
    expect(await screen.findByText("diffs/diff-customers/result.parquet")).toBeInTheDocument();

    await user.type(screen.getByLabelText("Key columns"), "order_id");
    await waitFor(() =>
      expect(onRunDiff).toHaveBeenCalledWith(
        { kind: "transformResult", transformId: "left-customers", semanticHash: "semantic-left-customers" },
        { kind: "transformResult", transformId: "right-customers", semanticHash: "semantic-right-customers" },
        ["order_id"],
      ),
    );
    expect(api.datasetPreviewDiff).toHaveBeenCalledWith("diff-customers");
    expect(await screen.findByText(/Added 1 · Removed 2 · Changed 3 · Unchanged 4/)).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "sales" }));
    expect(screen.getByLabelText("Key columns")).toHaveValue("");
    expect(screen.queryByText("diffs/diff-customers/result.parquet")).not.toBeInTheDocument();
    expect(await screen.findByText("diffs/diff-sales/result.parquet")).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "customers" }));
    expect(screen.getByLabelText("Key columns")).toHaveValue("order_id");
    expect(screen.getByText("diffs/diff-customers/result.parquet")).toBeInTheDocument();
  });

  it("ignores an old comparison response without clearing the new request state", async () => {
    const oldRequest = deferred<DiffAttempt>();
    const newRequest = deferred<DiffAttempt>();
    const onRunDiff = vi
      .fn()
      .mockImplementationOnce(() => oldRequest.promise)
      .mockImplementationOnce(() => newRequest.promise);
    vi.mocked(api.listTransforms).mockResolvedValue([
      record({ transformId: "left-old", parentRunId: "run-old-1", semanticHash: "semantic-left-old" }),
      record({ transformId: "right-old", parentRunId: "run-old-2", semanticHash: "semantic-right-old" }),
      record({ transformId: "left-new", parentRunId: "run-new-1", semanticHash: "semantic-left-new" }),
      record({ transformId: "right-new", parentRunId: "run-new-2", semanticHash: "semantic-right-new" }),
    ]);
    const view = renderPanel(onRunDiff, { leftRunId: "run-old-1", rightRunId: "run-old-2" });

    await screen.findByText("left-old");
    await waitFor(() => expect(onRunDiff).toHaveBeenCalledTimes(1));

    view.rerender(
      <LocaleProvider locale="english">
        <RunDiffPanel comparison={{ leftRunId: "run-new-1", rightRunId: "run-new-2" }} onRunDiff={onRunDiff} />
      </LocaleProvider>,
    );
    await screen.findByText("left-new");
    await waitFor(() => expect(onRunDiff).toHaveBeenCalledTimes(2));

    await act(async () => oldRequest.resolve(attempt("diff-old")));
    expect(screen.queryByText("diffs/diff-old/result.parquet")).not.toBeInTheDocument();
    expect(api.datasetPreviewDiff).not.toHaveBeenCalledWith("diff-old");
    expect(screen.getByLabelText("Comparing…")).toBeInTheDocument();
    expect(screen.getByLabelText("Key columns")).toBeDisabled();

    await act(async () => newRequest.resolve(attempt("diff-new")));
    expect(await screen.findByText("diffs/diff-new/result.parquet")).toBeInTheDocument();
    expect(screen.queryByText("diffs/diff-old/result.parquet")).not.toBeInTheDocument();
  });

  it("passes an empty key list for automatic set comparison", async () => {
    const { onRunDiff } = renderPanel();

    await screen.findByRole("tab", { name: "customers" });
    await waitFor(() => expect(onRunDiff).toHaveBeenCalledWith(expect.anything(), expect.anything(), []));
    expect(screen.queryByRole("button", { name: "Compare" })).not.toBeInTheDocument();
  });
});
