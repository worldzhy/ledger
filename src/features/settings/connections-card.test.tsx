import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { Connection } from "@/lib/generated";

import { ConnectionsCard } from "./connections-card";

const mocks = vi.hoisted(() => ({
  connections: vi.fn(),
  saveConnection: vi.fn(),
  deleteConnection: vi.fn(),
  testConnection: vi.fn(),
}));

vi.mock("@/lib/api", () => ({
  api: mocks,
  errorMessage: (caught: unknown) => (caught instanceof Error ? caught.message : String(caught)),
}));

const warehouse: Connection = {
  connectionId: "database-1",
  kind: "postgres",
  label: "Warehouse",
  endpoint: "",
  credentialRef: "credential-1",
  transport: { kind: "direct" },
};

function renderCard() {
  return render(
    <LocaleProvider locale="english">
      <ConnectionsCard disabled={false} />
    </LocaleProvider>,
  );
}

describe("ConnectionsCard", () => {
  beforeEach(() => {
    mocks.connections.mockReset().mockResolvedValue([warehouse]);
    mocks.saveConnection
      .mockReset()
      .mockImplementation(async (connection: Connection) => [
        warehouse,
        { ...connection, connectionId: "database-2", credentialRef: "credential-2" },
      ]);
    mocks.deleteConnection.mockReset().mockResolvedValue([]);
    mocks.testConnection.mockReset().mockResolvedValue({ ok: true, detail: "Connection succeeded." });
  });

  it("creates and tests a connection without inserting a draft row", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Warehouse")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add connection" }));
    expect(screen.getAllByRole("article")).toHaveLength(1);
    expect(mocks.saveConnection).not.toHaveBeenCalled();
    await user.type(screen.getByLabelText("Name"), "Analytics");
    await user.type(screen.getByLabelText("Credential"), "sqlite:/analytics.db?mode=ro");
    await user.click(screen.getByRole("button", { name: "Save and test" }));

    await waitFor(() => expect(mocks.saveConnection).toHaveBeenCalledOnce());
    expect(mocks.saveConnection).toHaveBeenCalledWith(
      expect.objectContaining({ label: "Analytics", kind: "sqlite" }),
      "sqlite:/analytics.db?mode=ro",
    );
    expect(mocks.testConnection).toHaveBeenCalledWith("database-2");
    expect(await screen.findByText("Analytics")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Add database connection" })).not.toBeInTheDocument();
  });

  it("tests the saved connection without saving it again", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Warehouse")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Test" }));

    await waitFor(() => expect(mocks.testConnection).toHaveBeenCalledWith("database-1"));
    expect(mocks.saveConnection).not.toHaveBeenCalled();
  });

  it("cancels deletion or confirms it immediately", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Warehouse")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Delete" }));
    const confirmation = screen.getByRole("dialog", { name: "Delete database connection?" });
    await user.click(within(confirmation).getByRole("button", { name: "Cancel" }));
    expect(mocks.deleteConnection).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Delete" }));
    const reopened = screen.getByRole("dialog", { name: "Delete database connection?" });
    await user.click(within(reopened).getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(mocks.deleteConnection).toHaveBeenCalledWith("database-1"));
    expect(await screen.findByText("Database connection deleted.")).toBeInTheDocument();
  });

  it("confirms before discarding a dirty draft", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Warehouse")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add connection" }));
    await user.type(screen.getByLabelText("Name"), "Unsaved");
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const confirmation = screen.getByRole("dialog", { name: "Discard unsaved changes?" });
    await user.click(within(confirmation).getByRole("button", { name: "Discard changes" }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(mocks.saveConnection).not.toHaveBeenCalled();
  });
});
