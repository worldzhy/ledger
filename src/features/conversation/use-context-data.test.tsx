import { act, renderHook, waitFor } from "@testing-library/react";
import type { PropsWithChildren } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DatasetRef, DiffAttempt } from "@/lib/generated";

import { useContextData } from "./use-context-data";

vi.mock("@/lib/api", () => ({
  api: {
    listImportedFiles: vi.fn(),
    listGeneratedFiles: vi.fn(),
    projectPolicy: vi.fn(),
    datasetDiff: vi.fn(),
    datasetListDiffs: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

const left: DatasetRef = { kind: "transformResult", transformId: "left", semanticHash: "left-hash" };
const right: DatasetRef = { kind: "transformResult", transformId: "right", semanticHash: "right-hash" };

const diffAttempt: DiffAttempt = {
  record: {
    diffId: "diff-new",
    left,
    right,
    keyColumns: [],
    status: "succeeded",
    initiatedBy: { kind: "manual" },
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:01Z",
  },
  message: null,
};

function wrapper({ children }: PropsWithChildren) {
  return <LocaleProvider locale="english">{children}</LocaleProvider>;
}

describe("useContextData runDiff", () => {
  beforeEach(() => {
    vi.mocked(api.listImportedFiles).mockReset().mockResolvedValue([]);
    vi.mocked(api.listGeneratedFiles).mockReset().mockResolvedValue([]);
    vi.mocked(api.projectPolicy)
      .mockReset()
      .mockResolvedValue({
        version: 1,
        grants: [],
        connectionGrants: [],
        context: { samples: { rows: 1, columns: [], allowedEndpoints: [] }, tokenBudget: 0 },
      });
    vi.mocked(api.datasetDiff).mockReset().mockResolvedValue(diffAttempt);
    vi.mocked(api.datasetListDiffs).mockReset().mockResolvedValueOnce([]).mockResolvedValueOnce([diffAttempt.record]);
  });

  it("returns the attempt and immediately replaces the shared Diff history", async () => {
    const onError = vi.fn();
    const { result } = renderHook(
      () => useContextData({ projectDir: "/project", active: null, onError, onBusy: vi.fn() }),
      { wrapper },
    );
    await waitFor(() => expect(api.datasetListDiffs).toHaveBeenCalledTimes(1));

    let returnedAttempt: DiffAttempt | undefined;
    await act(async () => {
      returnedAttempt = await result.current.runDiff(left, right, []);
    });

    expect(returnedAttempt).toBe(diffAttempt);
    expect(api.datasetDiff).toHaveBeenCalledWith(left, right, []);
    expect(api.datasetListDiffs).toHaveBeenCalledTimes(2);
    expect(result.current.diffs.map((diff) => diff.diffId)).toEqual(["diff-new"]);
    expect(onError).not.toHaveBeenCalled();
  });
});
