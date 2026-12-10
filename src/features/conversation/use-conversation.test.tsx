import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ReactNode } from "react";

import { LocaleProvider } from "@/i18n/locale";
import type { AgentEvent, ApprovalRequest, ConversationSession, ToolCallRecord } from "@/lib/generated";

const { listeners } = vi.hoisted(() => ({
  listeners: {} as Record<string, (event: { payload: unknown }) => void>,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners[name] = handler;
    return () => {
      delete listeners[name];
    };
  }),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(async () => null),
}));
vi.mock("@/lib/api", () => ({
  api: {
    loadSession: vi.fn(),
    pendingApprovals: vi.fn(),
    resolveApproval: vi.fn(),
    createSession: vi.fn(),
    sendMessage: vi.fn(),
    runModelInfer: vi.fn(),
    importProjectFile: vi.fn(),
    contextRecords: vi.fn(),
    projectPolicy: vi.fn(),
    datasetListDiffs: vi.fn(),
    readArtifact: vi.fn(),
  },
  errorMessage: (value: unknown) => (value instanceof Error ? value.message : String(value)),
}));

import { api } from "@/lib/api";

import { useConversation } from "./use-conversation";

const session: ConversationSession = {
  id: "s1",
  title: "会话",
  pinned: false,
  createdAt: "2026-01-01T00:00:00Z",
  updatedAt: "2026-01-01T00:00:00Z",
  messages: [],
};

const approval: ApprovalRequest = {
  id: "call-1",
  tool: "connection.extract",
  target: "postgres://demo",
  category: "inboundRead",
  summary: "抽取资源",
  impact: "写入 .ledger/extractions",
  reversible: true,
  fields: [],
  permanentAllowed: false,
};

function mockApi() {
  vi.mocked(api.loadSession).mockResolvedValue(session);
  vi.mocked(api.pendingApprovals).mockResolvedValue([approval]);
  vi.mocked(api.contextRecords).mockResolvedValue([]);
}

function wrapWithProvider() {
  return ({ children }: { children: ReactNode }) => <LocaleProvider locale="chinese">{children}</LocaleProvider>;
}

/** A succeeded tool record as persisted in the SQLite audit log. */
function toolRecord(tool: string, status = "succeeded"): ToolCallRecord {
  return {
    id: "call-1",
    tool,
    target: "demo",
    category: "localWrite",
    requestSummary: "",
    requestHash: "",
    approval: null,
    authorization: null,
    status,
    bytesIn: 0,
    bytesOut: 0,
    artifactPath: null,
    artifactHash: null,
    rowCount: null,
    errorCode: null,
    errorMessage: null,
    startedAt: "2026-01-01T00:00:00Z",
    finishedAt: "2026-01-01T00:00:00Z",
    durationMs: 0,
    sessionId: "s1",
    runId: null,
  } as unknown as ToolCallRecord;
}

function toolFinishedEvent(tool: string, status?: string): AgentEvent {
  return {
    kind: "toolFinished",
    sessionId: "s1",
    messageId: null,
    text: null,
    message: null,
    approval: null,
    record: toolRecord(tool, status),
    error: null,
  } as unknown as AgentEvent;
}

describe("useConversation approvals", () => {
  beforeEach(() => {
    vi.mocked(api.loadSession).mockReset();
    vi.mocked(api.pendingApprovals).mockReset();
    vi.mocked(api.resolveApproval).mockReset();
    vi.mocked(api.contextRecords).mockReset();
    mockApi();
  });

  it("resolves the approval and removes it from the pending list", async () => {
    vi.mocked(api.resolveApproval).mockResolvedValue(null);
    const { result } = renderHook(() => useConversation({ projectDir: "/workspace", disabled: false }), {
      wrapper: wrapWithProvider(),
    });

    // Open a session first (task click opens its window)
    await act(async () => {
      await result.current.openSession("s1");
    });

    await waitFor(() => expect(result.current.approvals).toHaveLength(1));
    await act(async () => {
      await result.current.decide("call-1", "allowOnce");
    });

    expect(api.resolveApproval).toHaveBeenCalledWith("s1", "call-1", "allowOnce");
    expect(result.current.approvals).toHaveLength(0);
    expect(result.current.error).toBeNull();
  });

  it("keeps the approval and reports why it was not resolved", async () => {
    vi.mocked(api.resolveApproval).mockRejectedValue(new Error("turn is not running"));
    const { result } = renderHook(() => useConversation({ projectDir: "/workspace", disabled: false }), {
      wrapper: wrapWithProvider(),
    });

    await act(async () => {
      await result.current.openSession("s1");
    });

    await waitFor(() => expect(result.current.approvals).toHaveLength(1));
    await act(async () => {
      await result.current.decide("call-1", "deny");
    });

    expect(result.current.approvals).toHaveLength(1);
    expect(result.current.error).toBe("turn is not running");
  });
});

describe("useConversation boot without a workspace", () => {
  beforeEach(() => {
    vi.mocked(api.loadSession).mockReset();
    vi.mocked(api.pendingApprovals).mockReset();
  });

  it("starts with no active session and no auto-load", async () => {
    const { result } = renderHook(() => useConversation({ projectDir: null, disabled: false }), {
      wrapper: wrapWithProvider(),
    });

    await waitFor(() => expect(result.current.active).toBeNull());

    expect(api.loadSession).not.toHaveBeenCalled();
    expect(api.pendingApprovals).not.toHaveBeenCalled();
    expect(result.current.error).toBeNull();
    expect(result.current.active).toBeNull();
  });
});

describe("useConversation tool completion", () => {
  beforeEach(() => {
    vi.mocked(api.loadSession).mockReset();
    vi.mocked(api.pendingApprovals).mockReset();
    vi.mocked(api.contextRecords).mockReset();
    mockApi();
  });

  it("refreshes tasks and invalidates DAG state only after successful task writes", async () => {
    const onTasksChanged = vi.fn();
    const onDagChanged = vi.fn();
    const { result } = renderHook(
      () => useConversation({ projectDir: "/workspace", disabled: false, onTasksChanged, onDagChanged }),
      { wrapper: wrapWithProvider() },
    );

    await act(async () => {
      await result.current.openSession("s1");
    });

    const handler = listeners["conversation://event"];
    expect(handler).toBeTypeOf("function");

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.create") });
      handler({ payload: toolFinishedEvent("task.update_description", "failed") });
    });
    expect(onTasksChanged).not.toHaveBeenCalled();

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.update_description") });
    });
    expect(onTasksChanged).toHaveBeenCalledTimes(1);

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.finalize", "failed") });
    });
    expect(onTasksChanged).toHaveBeenCalledTimes(1);

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.finalize") });
    });
    expect(onTasksChanged).toHaveBeenCalledTimes(2);
    expect(onDagChanged).not.toHaveBeenCalled();

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.update_dag", "failed") });
    });
    expect(onTasksChanged).toHaveBeenCalledTimes(2);
    expect(onDagChanged).not.toHaveBeenCalled();

    await act(async () => {
      handler({ payload: toolFinishedEvent("task.update_dag") });
    });
    expect(onTasksChanged).toHaveBeenCalledTimes(3);
    expect(onDagChanged).toHaveBeenCalledWith("demo");
  });
});

describe("useConversation reference insertion", () => {
  it("adds a trailing space and signals the composer to place its caret", () => {
    const { result } = renderHook(() => useConversation({ projectDir: null, disabled: false }), {
      wrapper: wrapWithProvider(),
    });

    act(() => result.current.insertReference("[引用] importedFile:file-1@abc123"));

    expect(result.current.draft).toBe("[引用] importedFile:file-1@abc123 ");
    expect(result.current.referenceInsertionRevision).toBe(1);
  });
});
