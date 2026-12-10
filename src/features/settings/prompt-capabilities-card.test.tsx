import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { PromptCapabilities, PromptCapability } from "@/lib/generated";

import { PromptCapabilitiesCard } from "./prompt-capabilities-card";

const mocks = vi.hoisted(() => ({
  promptCapabilities: vi.fn(),
  savePromptCapability: vi.fn(),
  deletePromptCapability: vi.fn(),
}));

vi.mock("@/lib/api", () => ({
  api: mocks,
  errorMessage: (caught: unknown) => String(caught),
}));

const emptyCatalog: PromptCapabilities = { commands: [], skills: [] };

function renderCard() {
  return render(
    <LocaleProvider locale="english">
      <PromptCapabilitiesCard source="global" capabilitiesRevision={0} disabled={false} />
    </LocaleProvider>,
  );
}

describe("PromptCapabilitiesCard", () => {
  beforeEach(() => {
    mocks.promptCapabilities.mockReset().mockResolvedValue(emptyCatalog);
    mocks.savePromptCapability.mockReset();
    mocks.deletePromptCapability.mockReset();
  });

  it("shows a complete empty state and creates a command from the focused editor", async () => {
    const user = userEvent.setup();
    const command: PromptCapability = {
      id: "global:weekly-report",
      name: "Weekly report",
      description: "Turn project updates into a weekly summary",
      content: "Summarize this week's updates.",
      source: "global",
    };
    mocks.savePromptCapability.mockResolvedValue({ commands: [command], skills: [] });
    renderCard();

    expect(await screen.findByText("No commands yet")).toBeInTheDocument();
    expect(screen.queryByText(/Nocommand/)).not.toBeInTheDocument();
    await user.click(screen.getAllByRole("button", { name: "New command" })[0]);

    expect(screen.getByRole("heading", { name: "New command" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.type(screen.getByLabelText("Name"), command.name);
    await user.type(screen.getByLabelText(/^Slug/), "weekly-report");
    await user.type(screen.getByLabelText("Description"), command.description);
    await user.type(screen.getByPlaceholderText(/Summarize this week's project updates/), command.content);
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(mocks.savePromptCapability).toHaveBeenCalledWith({
      kind: "command",
      source: "global",
      slug: "weekly-report",
      name: command.name,
      description: command.description,
      content: command.content,
      previousSlug: null,
    });
    expect(await screen.findByText("Command saved.")).toBeInTheDocument();
  });

  it("uses skill-specific copy throughout the empty state and editor", async () => {
    const user = userEvent.setup();
    renderCard();

    await screen.findByText("No commands yet");
    await user.click(screen.getByRole("button", { name: /Skills/ }));
    expect(await screen.findByText("No skills yet")).toBeInTheDocument();

    await user.click(screen.getAllByRole("button", { name: "New skill" })[0]);
    expect(screen.getByRole("heading", { name: "New skill" })).toBeInTheDocument();
    expect(screen.getByText("Instructions")).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Review SQL for correctness/)).toBeInTheDocument();
  });

  it("opens an existing command with its saved values", async () => {
    const user = userEvent.setup();
    const command: PromptCapability = {
      id: "global:weekly-report",
      name: "Weekly report",
      description: "Turn project updates into a weekly summary",
      content: "Summarize this week's updates.",
      source: "global",
    };
    mocks.promptCapabilities.mockResolvedValue({ commands: [command], skills: [] });
    renderCard();

    await user.click(await screen.findByRole("button", { name: /Weekly report/ }));

    expect(screen.getByRole("heading", { name: "Edit command" })).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveValue(command.name);
    expect(screen.getByLabelText(/^Slug/)).toHaveValue("weekly-report");
    expect(screen.getByPlaceholderText(/Summarize this week's project updates/)).toHaveValue(command.content);
    expect(screen.getByRole("button", { name: "Delete" })).toBeInTheDocument();
  });
});
