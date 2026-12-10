import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ArtifactPreview, TransformRecord } from "@/lib/generated";

import { ReviewPanel } from "./review-panel";

vi.mock("@/lib/api", () => ({
  api: {
    listTransforms: vi.fn(),
    previewTransform: vi.fn(),
    reviewTransformRows: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

function record(overrides: Partial<TransformRecord> = {}): TransformRecord {
  return {
    transformId: "a1",
    kind: "declared",
    nodeId: "sales",
    parentRunId: "run-1",
    name: "sales",
    implementation: "SELECT 1",
    scriptHash: "11111111aaaa",
    requiresReview: true,
    reviewableColumns: ["order_id"],
    inputs: [],
    reviewCounts: { reviewPending: 1, accepted: 0, rejected: 0, resolutionPending: 0, resolved: 0 },
    status: "succeeded",
    initiatedBy: { kind: "manual" },
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:01Z",
    ...overrides,
  };
}

function preview(): ArtifactPreview {
  return {
    path: "transforms/a1/result.parquet",
    kind: "table",
    bytes: 100,
    truncated: false,
    text: null,
    headers: ["_row_id", "_review_status", "_determination", "order_id"],
    rows: [["r1", "pending", "determined", "A-1"]],
  };
}

function renderPanel() {
  return render(
    <LocaleProvider locale="chinese">
      <ReviewPanel taskRunId="run-1" disabled={false} onRetryTransform={async () => {}} />
    </LocaleProvider>,
  );
}

describe("ReviewPanel", () => {
  beforeEach(() => {
    vi.mocked(api.listTransforms).mockReset();
    vi.mocked(api.previewTransform).mockReset();
    vi.mocked(api.reviewTransformRows).mockReset();
  });

  it("submits the selected row ids with the chosen decision", async () => {
    vi.mocked(api.listTransforms).mockResolvedValue([record()]);
    vi.mocked(api.previewTransform).mockResolvedValue(preview());
    vi.mocked(api.reviewTransformRows).mockResolvedValue(
      record({ reviewCounts: { reviewPending: 0, accepted: 1, rejected: 0, resolutionPending: 0, resolved: 0 } }),
    );
    const user = userEvent.setup();

    renderPanel();

    await user.click(await screen.findByLabelText("选择行 r1"));
    await user.click(screen.getByRole("button", { name: "接受 1" }));

    expect(api.reviewTransformRows).toHaveBeenCalledWith("a1", ["r1"], { review: "accept" }, undefined);
  });

  it("refetches the pending view after switching the status filter", async () => {
    vi.mocked(api.listTransforms).mockResolvedValue([record()]);
    vi.mocked(api.previewTransform).mockResolvedValue(preview());
    const user = userEvent.setup();

    renderPanel();

    await waitFor(() => expect(api.previewTransform).toHaveBeenCalledWith("a1", "pending", 100));
    const filters = screen.getAllByRole("button", { name: "已拒绝" });
    await user.click(filters[0]);

    await waitFor(() => expect(api.previewTransform).toHaveBeenCalledWith("a1", "rejected", 100));
  });

  it("only shows reviewable results produced by the selected task run", async () => {
    vi.mocked(api.listTransforms).mockResolvedValue([
      record(),
      record({ transformId: "a2", parentRunId: "run-2", name: "other_run" }),
    ]);
    vi.mocked(api.previewTransform).mockResolvedValue(preview());

    renderPanel();

    expect(await screen.findByText("sales")).toBeInTheDocument();
    expect(screen.queryByText("other_run")).not.toBeInTheDocument();
  });

  it("keeps the reviewable result visible when the write-back fails", async () => {
    vi.mocked(api.listTransforms).mockResolvedValue([record()]);
    vi.mocked(api.previewTransform).mockResolvedValue(preview());
    vi.mocked(api.reviewTransformRows).mockRejectedValue(new Error("workspace is locked"));
    const user = userEvent.setup();

    renderPanel();

    await user.click(await screen.findByLabelText("选择行 r1"));
    await user.click(screen.getByRole("button", { name: "接受 1" }));

    expect(await screen.findByText("workspace is locked")).toBeInTheDocument();
    expect(screen.getByText("sales")).toBeInTheDocument();
  });
});
