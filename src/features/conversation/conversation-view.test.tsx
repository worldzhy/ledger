import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ConversationSession } from "@/lib/generated";

import { SideFooter } from "./conversation-view";
import { MessageList } from "./message-list";

function renderSideFooter(name: string | null, email: string | null) {
  return render(
    <LocaleProvider locale="english">
      <SideFooter disabled={false} name={name} email={email} activeSection={null} onSelectSection={() => undefined} />
    </LocaleProvider>,
  );
}

describe("MessageList", () => {
  it("hides the empty assistant placeholder for tool calls but keeps the tool badge", () => {
    const active = {
      id: "session-1",
      title: "Task",
      pinned: false,
      createdAt: "2026-12-10T00:00:00Z",
      updatedAt: "2026-12-10T00:00:00Z",
      messages: [
        {
          id: "message-1",
          role: "assistant",
          createdAt: "2026-12-10T00:00:00Z",
          content: "",
          toolCalls: [{ id: "call-1", tool: "dataset.transform", arguments: "{}" }],
          toolCallId: null,
          toolName: null,
          toolResult: null,
        },
      ],
    } as ConversationSession;

    render(
      <LocaleProvider locale="english">
        <MessageList
          active={active}
          streaming={{}}
          approvals={[]}
          records={{}}
          bottom={{ current: null }}
          disabled={false}
          restoreCardOpen={false}
          onCloseRestoreCard={() => undefined}
          onDecide={() => undefined}
          onOpenScript={() => undefined}
        />
      </LocaleProvider>,
    );

    expect(screen.queryByText("(no text output)")).not.toBeInTheDocument();
    expect(screen.getByText("Transform local dataset")).toBeInTheDocument();
  });

  it("opens a written transform script from its conversation card", async () => {
    const script = {
      scriptId: "script-1",
      name: "format-phone-us",
      language: "sql",
      scriptHash: "a".repeat(64),
      createdAt: "2026-12-11T00:00:00Z",
    } as const;
    const active = {
      id: "session-1",
      title: "Conversation",
      pinned: false,
      createdAt: "2026-12-11T00:00:00Z",
      updatedAt: "2026-12-11T00:00:00Z",
      messages: [
        {
          id: "message-script",
          role: "tool",
          createdAt: "2026-12-11T00:00:00Z",
          content: "",
          toolCalls: [],
          toolCallId: "call-script",
          toolName: "script.write",
          toolResult: {
            protocol: "ledger.tool.v1",
            status: "succeeded",
            errorCode: null,
            errorMessage: null,
            artifactPath: null,
            dataset: null,
            bytesIn: 20,
            bytesOut: 20,
            contentHash: script.scriptHash,
            rowCount: null,
            columns: [],
            truncated: false,
            statusCode: null,
            text: JSON.stringify(script),
            run: null,
            durationMs: 0,
          },
        },
      ],
    } as ConversationSession;
    const onOpenScript = vi.fn();
    render(
      <LocaleProvider locale="english">
        <MessageList
          active={active}
          streaming={{}}
          approvals={[]}
          records={{}}
          bottom={{ current: null }}
          disabled={false}
          restoreCardOpen={false}
          onCloseRestoreCard={() => undefined}
          onDecide={() => undefined}
          onOpenScript={onOpenScript}
        />
      </LocaleProvider>,
    );

    await userEvent.click(screen.getByRole("button", { name: /format-phone-us/ }));
    expect(onOpenScript).toHaveBeenCalledWith({ kind: "definition", script });
  });
});

describe("SideFooter", () => {
  it("shows the user's name and email", () => {
    renderSideFooter("Test User", "test@example.com");

    expect(screen.getByText("Test User")).toBeInTheDocument();
    expect(screen.getByText("test@example.com")).toBeInTheDocument();
  });

  it("does not fall back to a user ID when profile fields are missing", () => {
    renderSideFooter(null, null);

    expect(screen.getByText("Account")).toBeInTheDocument();
    expect(screen.queryByText(/account-|user-/i)).not.toBeInTheDocument();
  });
});
