import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { DiffRecord, ExtractionBatchSummary, GeneratedFile, ImportedFile, TransformRecord } from "@/lib/generated";

import { LocalFiles } from "./local-files";

const importedFile: ImportedFile = {
  importedFileId: "import-1",
  filename: "accounts.csv",
  contentHash: "a".repeat(64),
  sizeBytes: 100,
  format: "csv",
  importedAt: "2026-01-01T00:00:00Z",
};

const generatedFile: GeneratedFile = {
  logicalPath: "reports/accounts.csv",
  currentHash: "b".repeat(64),
  sizeBytes: 120,
  source: "agent",
  updatedAt: "2026-01-01T00:00:00Z",
};

const batch = {
  extractionId: "extraction-1",
  connectionId: "warehouse",
  resource: "customers",
  status: "committed",
  writeMode: "append",
  primaryKey: [],
  files: 1,
  rowCount: 10,
  bytes: 200,
  startedAt: "2026-01-01T00:00:00Z",
  finishedAt: "2026-01-01T00:00:01Z",
  table: { kind: "extractionBatch", extractionId: "extraction-1", connectionId: "warehouse", resource: "customers" },
} as ExtractionBatchSummary;

const transform = {
  transformId: "transform-1",
  name: "resolve_accounts",
  status: "succeeded",
  rowCount: 8,
  bytes: 150,
  semanticHash: "semantic-1",
  finishedAt: "2026-01-01T00:00:00Z",
} as TransformRecord;

function diff(index: number): DiffRecord {
  return {
    diffId: `diff-${index}`,
    left: { kind: "importedFile", importedFileId: `left-${index}`, sha256: `left-${index}` },
    right: { kind: "importedFile", importedFileId: `right-${index}`, sha256: `right-${index}` },
    keyColumns: [],
    status: "succeeded",
    counts: { added: index, removed: 0, changed: 0, unchanged: 1 },
    initiatedBy: { kind: "manual" },
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:01Z",
  };
}

describe("LocalFiles", () => {
  it("groups imported, generated, and all Diff results under Local files", async () => {
    const user = userEvent.setup();
    const onPreview = vi.fn();
    const onPreviewDataset = vi.fn();
    const onPreviewDiff = vi.fn();
    render(
      <LocaleProvider locale="english">
        <LocalFiles
          importedFiles={[importedFile]}
          generatedFiles={[generatedFile]}
          batches={[batch]}
          transforms={[transform]}
          diffs={[diff(1), diff(2), diff(3), diff(4)]}
          busy={false}
          onImport={vi.fn()}
          onInsert={vi.fn()}
          onPreview={onPreview}
          onPreviewDataset={onPreviewDataset}
          onPreviewDiff={onPreviewDiff}
        />
      </LocaleProvider>,
    );

    expect(screen.getByText("Imported files（2）")).toBeInTheDocument();
    expect(screen.getByText("Generated files（2）")).toBeInTheDocument();
    expect(screen.getByText("Diff results（4）")).toBeInTheDocument();
    for (const index of [1, 2, 3, 4]) {
      expect(screen.getByRole("button", { name: new RegExp(`left-${index}`) })).toBeInTheDocument();
    }

    await user.click(screen.getByRole("button", { name: /^accounts\.csv/ }));
    expect(onPreviewDataset).toHaveBeenCalledWith({
      kind: "importedFile",
      importedFileId: "import-1",
      sha256: "a".repeat(64),
    });
    await user.click(screen.getByRole("button", { name: /reports\/accounts\.csv/ }));
    expect(onPreview).toHaveBeenCalledWith("reports/accounts.csv", "b".repeat(64));
    await user.click(screen.getByRole("button", { name: /resolve_accounts/ }));
    expect(onPreviewDataset).toHaveBeenCalledWith({
      kind: "transformResult",
      transformId: "transform-1",
      semanticHash: "semantic-1",
    });
    await user.click(screen.getByRole("button", { name: /left-4/ }));
    expect(onPreviewDiff).toHaveBeenCalledWith("diff-4");
  });
});
