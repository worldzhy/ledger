import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ArtifactPreview } from "@/lib/generated";

vi.mock("@/features/dataset/use-dataset-workbench", () => ({
  useDatasetWorkbench: () => ({
    busy: null,
    connections: [],
    catalogs: [],
    batches: [],
    testResults: [],
    queryAttempt: null,
    discoverOne: vi.fn(),
    testConnection: vi.fn(),
    extractOne: vi.fn(),
    previewTable: vi.fn(),
  }),
}));

vi.mock("@/lib/api", () => ({
  api: {
    backupList: vi.fn(),
    listTransforms: vi.fn(),
    readArtifact: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

import { useConversationSidebar } from "./use-conversation-sidebar";
import type { ConversationSidebarOptions } from "./use-conversation-sidebar";

function artifact(text: string): ArtifactPreview {
  return {
    path: "reports/result.txt",
    kind: "text",
    bytes: text.length,
    truncated: false,
    text,
    headers: [],
    rows: [],
  };
}

function options(): ConversationSidebarOptions {
  return {
    projectDir: "/workspace",
    locked: false,
    loading: false,
    importedFiles: [],
    generatedFiles: [],
    diffs: [],
    tasksRevision: 0,
    selectedTaskId: null,
    importFile: vi.fn(),
    insertReference: vi.fn(),
    previewDiff: vi.fn(),
    onPreviewDataset: vi.fn(),
    onNewTask: vi.fn(),
    onOpenTask: vi.fn(),
    onOpenSettings: vi.fn(),
    onInspectorTab: vi.fn(),
    onOpenScript: vi.fn(),
    onClearScriptSelection: vi.fn(),
    onClearRunComparison: vi.fn(),
  };
}

describe("useConversationSidebar artifact versions", () => {
  beforeEach(() => {
    vi.mocked(api.backupList).mockResolvedValue([]);
    vi.mocked(api.listTransforms).mockResolvedValue([]);
  });

  it("switches between versions of one path and closes only the selected version", async () => {
    vi.mocked(api.readArtifact).mockImplementation(async (_path, contentHash) => artifact(contentHash ?? "current"));
    const { result } = renderHook(() => useConversationSidebar(options()));

    await act(async () => result.current.togglePreview("reports/result.txt", "hash-a"));
    expect(result.current.preview?.text).toBe("hash-a");

    await act(async () => result.current.togglePreview("reports/result.txt", "hash-b"));
    expect(result.current.preview?.text).toBe("hash-b");

    await act(async () => result.current.togglePreview("reports/result.txt", "hash-c"));
    expect(result.current.preview?.text).toBe("hash-c");

    await act(async () => result.current.togglePreview("reports/result.txt", "hash-c"));
    expect(result.current.preview).toBeNull();
    expect(api.readArtifact).toHaveBeenCalledTimes(3);
  });
});
