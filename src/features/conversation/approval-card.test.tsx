import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ApprovalRequest, DeliverPlan, Catalog } from "@/lib/generated";

vi.mock("@/lib/api", () => ({
  api: {
    dataDiscover: vi.fn(),
    dataDeliverDryRunRerun: vi.fn(),
    dataDeliverApprove: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
  commandError: (value: unknown) =>
    value instanceof Error ? value : { message: String(value), code: "unknown", retryAfterMs: null },
}));

import { api } from "@/lib/api";

import { ApprovalCard } from "./approval-card";
import { DeliverApprovalSection, type RerunOutcome } from "./deliver-approval-section";

const plan: DeliverPlan = {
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

function deliverRequest(overrides: Partial<ApprovalRequest> = {}): ApprovalRequest {
  return {
    id: "call-deliver",
    tool: "data.deliver",
    target: "postgres://demo/customers",
    category: "outboundWrite",
    summary: "回写预检",
    impact: "仅预检影响行数",
    reversible: true,
    fields: ["目标表：customers"],
    permanentAllowed: false,
    deliverPlan: plan,
    deliverSource: {
      kind: "extractionBatch",
      connectionId: "conn-demo",
      resource: "customers",
      extractionId: "ext-1",
    },
    deliverTaskRunId: "tr-1",
    ...overrides,
  };
}

function nonDeliverRequest(): ApprovalRequest {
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
    deliverPlan: null,
    deliverSource: null,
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

describe("ApprovalCard apply state machine (AC-2, AC-6)", () => {
  beforeEach(() => {
    vi.mocked(api.dataDiscover).mockReset();
    vi.mocked(api.dataDiscover).mockResolvedValue(catalog);
    vi.mocked(api.dataDeliverDryRunRerun).mockReset();
    vi.mocked(api.dataDeliverDryRunRerun).mockResolvedValue({
      affectedRows: 12,
      insertedRows: null,
      updatedRows: 12,
      deletedRows: 0,
      backupId: null,
      takenAt: "2026-01-01T00:00:00Z",
    });
    vi.mocked(api.dataDeliverApprove).mockReset();
    vi.mocked(api.dataDeliverApprove).mockResolvedValue(undefined);
  });

  it("blocks approve while the resident preview is empty, then enables it after a re-run lands", async () => {
    const user = userEvent.setup();
    setup(deliverRequest());

    // Empty preview: approve disabled.
    expect(approveButton()).toBeDisabled();
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("请确认映射后点预览");

    // First re-run lands a stable N.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("预检通过");
  });

  it("voids the prior preview and re-blocks approve when the user edits the column map", async () => {
    const user = userEvent.setup();
    setup(deliverRequest());

    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());

    // Edit the target column of the draft mapping: value -> email.
    const targetSelect = screen.getByLabelText("目标列") as HTMLSelectElement;
    await user.selectOptions(targetSelect, "email");

    await waitFor(() => expect(approveButton()).toBeDisabled());
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("待重跑 dry-run");

    // Re-run restores a stable preview and re-enables approve.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("预检通过");
  });

  it("renders the constrained dropdown options from the target table's real schema", async () => {
    setup(deliverRequest());
    await waitFor(() => expect(api.dataDiscover).toHaveBeenCalledWith("conn-1"));

    const targetSelect = screen.getByLabelText("目标列") as HTMLSelectElement;
    const options = Array.from(targetSelect.options).map((option) => option.value);
    expect(options).toEqual(["customer_id", "value", "email"]);
  });

  it("keeps approve enabled for ordinary approvals without an apply plan", () => {
    setup(nonDeliverRequest());
    expect(approveButton()).toBeEnabled();
    expect(screen.queryByTestId("deliver-preview")).toBeNull();
  });

  it("renders an approved vs rerun breakdown comparison table when the second gate drifts", async () => {
    const user = userEvent.setup();
    // First rerun lands a stable preview with updated=12.
    const stableBreakdown = { inserted: 0, updated: 12, deleted: 0 };
    // Second rerun drifts on updated (12 -> 8) and deleted (0 -> 2).
    let callCount = 0;
    const onRerunPreview = vi.fn(async (): Promise<RerunOutcome> => {
      callCount += 1;
      if (callCount === 1) {
        return { drifted: false, affectedRows: 12, breakdown: stableBreakdown, backupId: null, takenAt: "2026-01-01T00:00:00Z" };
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
      <DeliverApprovalSection
        plan={plan}
        source={{
          kind: "extractionBatch",
          connectionId: "conn-demo",
          resource: "customers",
          extractionId: "ext-1",
        }}
        taskRunId="tr-1"
        catalog={catalog}
        catalogLoading={false}
        catalogError={null}
        onRerunPreview={onRerunPreview}
        onApproveableChange={vi.fn()}
      />,
      { wrapper: ({ children }) => <LocaleProvider locale="chinese">{children}</LocaleProvider> },
    );

    // First rerun: stable preview shows the breakdown rows.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(screen.getByTestId("deliver-preview")).toHaveTextContent("预检通过"));

    // Second rerun: drift triggers the comparison table.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(screen.getByTestId("deliver-preview")).toHaveTextContent("重新确认"));

    // The drift table shows approved -> rerun for updated and deleted.
    const preview = screen.getByTestId("deliver-preview");
    expect(preview).toHaveTextContent("更新");
    expect(preview).toHaveTextContent("12");
    expect(preview).toHaveTextContent("8");
    expect(preview).toHaveTextContent("删除");
    expect(preview).toHaveTextContent("2");
  });

  it("R11-02: rolls preview back to stale and surfaces an error when persist fails", async () => {
    const user = userEvent.setup();
    vi.mocked(api.dataDeliverApprove).mockRejectedValue(new Error("disk full"));
    setup(deliverRequest());

    // Rerun resolves stable, but persist rejects; the preview settles back
    // to stale with the error surfaced (approve stays disabled).
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeDisabled());
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("待重跑 dry-run");
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("disk full");
  });

  it("R13-P2-02: a late persist failure from a superseded rerun does not clobber the newer stable", async () => {
    const user = userEvent.setup();
    // rerun#1's persist rejects late; rerun#2's persist resolves. Rerun
    // outcomes differ in affected rows (as two real dry-runs would in a
    // drifting time window), so stableRowsRef can tell them apart.
    let dryRunCall = 0;
    vi.mocked(api.dataDeliverDryRunRerun).mockImplementation(async () => {
      dryRunCall += 1;
      // Breakdown fields stay equal across the two reruns (so realRerun does
      // not flag drift), but the overall affected rows differ — the scenario
      // stableRowsRef must distinguish.
      return {
        affectedRows: dryRunCall === 1 ? 12 : 10,
        insertedRows: null,
        updatedRows: 12,
        deletedRows: 0,
        backupId: null,
        takenAt: "2026-01-01T00:00:00Z",
      };
    });
    let approveCall = 0;
    vi.mocked(api.dataDeliverApprove).mockImplementation(async () => {
      approveCall += 1;
      if (approveCall === 1) {
        // Keep rerun#1's persist pending until rerun#2 has landed.
        return await new Promise((_resolve, reject) =>
          setTimeout(() => reject(new Error("late")), 50),
        );
      }
      return undefined;
    });
    setup(deliverRequest());

    // rerun#1: stable(12) lands, persist#1 in flight.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());

    // rerun#2 (no edit, same epoch): stable(10) lands, persist#2 resolves.
    await user.click(screen.getByTestId("deliver-rerun"));
    await waitFor(() => expect(approveButton()).toBeEnabled());

    // Let persist#1's late rejection fire inside act; it must NOT roll back
    // stable(10) — stableRowsRef (10) !== persist#1's rows (12) => discarded.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 80));
    });
    expect(approveButton()).toBeEnabled();
    expect(screen.getByTestId("deliver-preview")).toHaveTextContent("预检通过");
  });
});
