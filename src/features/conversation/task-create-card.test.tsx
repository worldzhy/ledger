import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import { api } from "@/lib/api";
import type { ConversationSession } from "@/lib/generated";

import { TaskCreateCard } from "./task-create-card";

vi.mock("@/lib/api", () => ({
  api: {
    createTask: vi.fn(),
    restoreCreateTask: vi.fn(),
  },
  commandError: (value: unknown) => ({ message: value instanceof Error ? value.message : String(value) }),
}));

const session: ConversationSession = {
  id: "session-1",
  title: "New task",
  pinned: false,
  createdAt: "2026-12-10T00:00:00Z",
  updatedAt: "2026-12-10T00:00:00Z",
  messages: [],
};

describe("TaskCreateCard", () => {
  it("hands off to the new session instead of leaving a permanent success card", async () => {
    const user = userEvent.setup();
    const onCreated = vi.fn();
    vi.mocked(api.createTask).mockResolvedValue({} as Awaited<ReturnType<typeof api.createTask>>);

    render(
      <LocaleProvider locale="english">
        <TaskCreateCard session={session} onCreated={onCreated} />
      </LocaleProvider>,
    );

    await user.type(screen.getByRole("textbox"), "Summarize monthly sales");
    await user.click(screen.getByRole("button", { name: "Create" }));

    expect(api.createTask).toHaveBeenCalledWith("Summarize monthly sales", "session-1", "execute");
    expect(onCreated).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Task created.")).not.toBeInTheDocument();
  });
});
