import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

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
        />
      </LocaleProvider>,
    );

    expect(screen.queryByText("(no text output)")).not.toBeInTheDocument();
    expect(screen.getByText("Transform local dataset")).toBeInTheDocument();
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
