import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { AnalysisRecord, ArtifactPreview } from "@/lib/generated";

import { ReviewPanel } from "./review-panel";

vi.mock("@/lib/api", () => ({
  api: {
    listAnalyses: vi.fn(),
    previewAnalysis: vi.fn(),
    reviewAnalysisRows: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

function record(overrides: Partial<AnalysisRecord> = {}): AnalysisRecord {
  return {
    analysisId: "a1",
    flow: {
      name: "sales",
      scriptHash: "11111111aaaa",
      paramHash: "22222222bbbb",
      requiresReview: true,
    },
    inputs: [],
    reviewCounts: { pending: 1, accepted: 0, rejected: 0, deferred: 0 },
    status: "succeeded",
    initiatedBy: { kind: "manual" },
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:01Z",
    ...overrides,
  };
}

function preview(): ArtifactPreview {
  return {
    path: "analyses/a1/result.parquet",
    kind: "table",
    bytes: 100,
    truncated: false,
    text: null,
    headers: ["_row_id", "_review_status", "order_id"],
    rows: [["r1", "pending", "A-1"]],
  };
}

function renderPanel() {
  return render(
    <LocaleProvider locale="chinese">
      <ReviewPanel disabled={false} onOpenRun={() => {}} onRetryAnalysis={async () => {}} />
    </LocaleProvider>,
  );
}

describe("ReviewPanel", () => {
  beforeEach(() => {
    vi.mocked(api.listAnalyses).mockReset();
    vi.mocked(api.previewAnalysis).mockReset();
    vi.mocked(api.reviewAnalysisRows).mockReset();
  });

  it("submits the selected row ids with the chosen decision", async () => {
    vi.mocked(api.listAnalyses).mockResolvedValue([record()]);
    vi.mocked(api.previewAnalysis).mockResolvedValue(preview());
    vi.mocked(api.reviewAnalysisRows).mockResolvedValue(
      record({ reviewCounts: { pending: 0, accepted: 1, rejected: 0, deferred: 0 } }),
    );
    const user = userEvent.setup();

    renderPanel();

    await user.click(await screen.findByLabelText("选择行 r1"));
    await user.click(screen.getByRole("button", { name: "已接受 1 行" }));

    expect(api.reviewAnalysisRows).toHaveBeenCalledWith("a1", ["r1"], "accepted", undefined);
  });

  it("refetches the pending view after switching the status filter", async () => {
    vi.mocked(api.listAnalyses).mockResolvedValue([record()]);
    vi.mocked(api.previewAnalysis).mockResolvedValue(preview());
    const user = userEvent.setup();

    renderPanel();

    await waitFor(() => expect(api.previewAnalysis).toHaveBeenCalledWith("a1", "pending", 100));
    const filters = screen.getAllByRole("button", { name: "已拒绝" });
    await user.click(filters[0]);

    await waitFor(() => expect(api.previewAnalysis).toHaveBeenCalledWith("a1", "rejected", 100));
  });

  it("keeps the reviewable result visible when the write-back fails", async () => {
    vi.mocked(api.listAnalyses).mockResolvedValue([record()]);
    vi.mocked(api.previewAnalysis).mockResolvedValue(preview());
    vi.mocked(api.reviewAnalysisRows).mockRejectedValue(new Error("workspace is locked"));
    const user = userEvent.setup();

    renderPanel();

    await user.click(await screen.findByLabelText("选择行 r1"));
    await user.click(screen.getByRole("button", { name: "已接受 1 行" }));

    expect(await screen.findByText("workspace is locked")).toBeInTheDocument();
    expect(screen.getByText("sales")).toBeInTheDocument();
  });
});
