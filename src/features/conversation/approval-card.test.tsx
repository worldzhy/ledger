import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ApprovalRequest, Catalog, WriteBackPlan } from "@/lib/generated";

vi.mock("@/lib/api", () => ({
  api: {
    dataDiscover: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

import { ApprovalCard } from "./approval-card";
import { WriteBackApprovalSection, type RerunOutcome } from "./write-back-approval-section";

const plan: WriteBackPlan = {
  connectionId: "conn-1",
  targetTable: "customers",
  strategy: "updateListed",
  matchKeys: ["customer_id"],
  columnMap: [{ source: "corrected_value", target: "value" }],
};

const catalog: Catalog = {
  connectionId: "conn-1",
  discoveredAt: "2026-01-01T00:00:00Z",
  fingerprint: "fp",
  resources: [
    {
      resource: "customers",
      kind: "table",
      writeMode: "replace",
      primaryKey: ["customer_id"],
      schema: [
        { name: "customer_id", logicalType: { kind: "int64" }, nullable: false },
        { name: "value", logicalType: { kind: "string" }, nullable: true },
        { name: "email", logicalType: { kind: "string" }, nullable: true },
      ],
    },
  ],
};

function writeBackRequest(overrides: Partial<ApprovalRequest> = {}): ApprovalRequest {
  return {
    id: "call-wb",
    tool: "data.write_back",
    target: "postgres://demo/customers",
    category: "outboundWrite",
    summary: "回写预检",
    impact: "仅预检影响行数",
    reversible: true,
    fields: ["目标表：customers"],
    permanentAllowed: false,
    writeBackPlan: plan,
    ...overrides,
  };
}

function nonWriteBackRequest(): ApprovalRequest {
  return {
    id: "call-extract",
    tool: "data.extract",
    target: "postgres://demo",
    category: "inboundRead",
    summary: "抽取资源",
    impact: "写入 .ledger",
    reversible: true,
    fields: [],
    permanentAllowed: false,
    writeBackPlan: null,
  };
}

function setup(request: ApprovalRequest) {
  const onDecide = vi.fn();
  render(<ApprovalCard request={request} disabled={false} onDecide={onDecide} />, {
    wrapper: ({ children }) => <LocaleProvider locale="chinese">{children}</LocaleProvider>,
  });
  return onDecide;
}

function approveButton(): HTMLButtonElement {
  return screen.getByRole("button", { name: "允许本次" }) as HTMLButtonElement;
}

describe("ApprovalCard write-back state machine (AC-2, AC-6)", () => {
  beforeEach(() => {
    vi.mocked(api.dataDiscover).mockReset();
    vi.mocked(api.dataDiscover).mockResolvedValue(catalog);
  });

  it("blocks approve while the resident preview is empty, then enables it after a re-run lands", async () => {
    const user = userEvent.setup();
    setup(writeBackRequest());

    // Empty preview: approve disabled.
    expect(approveButton()).toBeDisabled();
    expect(screen.getByTestId("write-back-preview")).toHaveTextContent("尚未跑预检");

    // First re-run lands a stable N.
    await user.click(screen.getByTestId("write-back-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());
    expect(screen.getByTestId("write-back-preview")).toHaveTextContent("预检通过");
  });

  it("voids the prior preview and re-blocks approve when the user edits the column map", async () => {
    const user = userEvent.setup();
    setup(writeBackRequest());

    await user.click(screen.getByTestId("write-back-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());

    // Edit the target column of the draft mapping: value -> email.
    const targetSelect = screen.getByLabelText("目标列") as HTMLSelectElement;
    await user.selectOptions(targetSelect, "email");

    await waitFor(() => expect(approveButton()).toBeDisabled());
    expect(screen.getByTestId("write-back-preview")).toHaveTextContent("待重跑 dry-run");

    // Re-run restores a stable preview and re-enables approve.
    await user.click(screen.getByTestId("write-back-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());
    expect(screen.getByTestId("write-back-preview")).toHaveTextContent("预检通过");
  });

  it("renders the constrained dropdown options from the target table's real schema", async () => {
    setup(writeBackRequest());
    await waitFor(() => expect(api.dataDiscover).toHaveBeenCalledWith("conn-1"));

    const targetSelect = screen.getByLabelText("目标列") as HTMLSelectElement;
    const options = Array.from(targetSelect.options).map((option) => option.value);
    expect(options).toEqual(["customer_id", "value", "email"]);
  });

  it("keeps approve enabled for ordinary approvals without a write-back plan", () => {
    setup(nonWriteBackRequest());
    expect(approveButton()).toBeEnabled();
    expect(screen.queryByTestId("write-back-preview")).toBeNull();
  });

  it("renders an approved vs rerun breakdown comparison table when the second gate drifts", async () => {
    const user = userEvent.setup();
    // First rerun lands a stable preview with updated=12.
    const stableBreakdown = { inserted: 0, updated: 12, deleted: 0 };
    // Second rerun drifts on updated (12 -> 8) and deleted (0 -> 2).
    let callCount = 0;
    const onRerunPreview = vi.fn((): RerunOutcome => {
      callCount += 1;
      if (callCount === 1) {
        return { drifted: false, affectedRows: 12, breakdown: stableBreakdown };
      }
      return {
        drifted: true,
        approvedRows: 12,
        rerunRows: 10,
        approvedBreakdown: stableBreakdown,
        rerunBreakdown: { inserted: 0, updated: 8, deleted: 2 },
      };
    });

    render(
      <WriteBackApprovalSection
        plan={plan}
        catalog={catalog}
        catalogLoading={false}
        catalogError={null}
        onRerunPreview={onRerunPreview}
        onApproveableChange={vi.fn()}
      />,
      { wrapper: ({ children }) => <LocaleProvider locale="chinese">{children}</LocaleProvider> },
    );

    // First rerun: stable preview shows the breakdown rows.
    await user.click(screen.getByTestId("write-back-rerun"));
    await waitFor(() => expect(screen.getByTestId("write-back-preview")).toHaveTextContent("预检通过"));

    // Second rerun: drift triggers the comparison table.
    await user.click(screen.getByTestId("write-back-rerun"));
    await waitFor(() => expect(screen.getByTestId("write-back-preview")).toHaveTextContent("重新确认"));

    // The drift table shows approved -> rerun for updated and deleted.
    const preview = screen.getByTestId("write-back-preview");
    expect(preview).toHaveTextContent("更新");
    expect(preview).toHaveTextContent("12");
    expect(preview).toHaveTextContent("8");
    expect(preview).toHaveTextContent("删除");
    expect(preview).toHaveTextContent("2");
  });
});
