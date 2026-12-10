import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { ModelEndpoint, ModelSettings } from "@/lib/generated";

import { ModelEndpointsCard } from "./model-endpoints-card";

const mocks = vi.hoisted(() => ({
  modelSettings: vi.fn(),
  modelKeyHints: vi.fn(),
  saveModelSettings: vi.fn(),
  saveModelCredential: vi.fn(),
  testModel: vi.fn(),
}));

vi.mock("@/lib/api", () => ({
  api: mocks,
  errorMessage: (caught: unknown) => (caught instanceof Error ? caught.message : String(caught)),
}));

const primaryEndpoint: ModelEndpoint = {
  id: "model-1",
  label: "Primary",
  baseUrl: "https://api.example.com/v1",
  model: "example-model",
  credentialRef: "credential-1",
};

function settings(endpoints: ModelEndpoint[] = [primaryEndpoint]): ModelSettings {
  return { endpointId: endpoints[0]?.id ?? null, endpoints };
}

function renderCard() {
  return render(
    <LocaleProvider locale="english">
      <ModelEndpointsCard disabled={false} />
    </LocaleProvider>,
  );
}

describe("ModelEndpointsCard", () => {
  beforeEach(() => {
    mocks.modelSettings.mockReset().mockImplementation(async () => settings());
    mocks.modelKeyHints.mockReset().mockResolvedValue({ "model-1": "••••1234" });
    mocks.saveModelSettings.mockReset().mockImplementation(async (next: ModelSettings) => next);
    mocks.saveModelCredential.mockReset().mockResolvedValue(undefined);
    mocks.testModel.mockReset().mockResolvedValue({ ok: true, detail: "Connection succeeded." });
  });

  it("saves and tests only the new connection", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Primary")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add connection" }));
    expect(mocks.saveModelSettings).not.toHaveBeenCalled();
    await user.type(screen.getByLabelText("Name"), "Secondary");
    await user.type(screen.getByLabelText("Base URL"), "https://api.secondary.com/v1");
    await user.type(screen.getByLabelText("Model"), "secondary-model");
    await user.type(screen.getByLabelText("API Key"), "secret-key");
    await user.click(screen.getByRole("button", { name: "Save and test" }));

    await waitFor(() => expect(mocks.saveModelSettings).toHaveBeenCalledOnce());
    const submitted = mocks.saveModelSettings.mock.calls[0][0] as ModelSettings;
    expect(submitted.endpoints).toHaveLength(2);
    expect(submitted.endpoints[0]).toEqual(primaryEndpoint);
    expect(submitted.endpoints[1]).toMatchObject({ label: "Secondary", model: "secondary-model" });
    expect(mocks.saveModelCredential).toHaveBeenCalledWith(submitted.endpoints[1].id, "secret-key");
    expect(mocks.testModel).toHaveBeenCalledWith(submitted.endpoints[1].id);
    expect(await screen.findByText("Secondary")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Add model connection" })).not.toBeInTheDocument();
  });

  it("tests the saved connection without persisting settings", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Primary")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Test" }));

    await waitFor(() => expect(mocks.testModel).toHaveBeenCalledWith("model-1"));
    expect(mocks.saveModelSettings).not.toHaveBeenCalled();
    expect(await screen.findByText("Connection succeeded.")).toBeInTheDocument();
  });

  it("keeps the saved connection and closes the editor when its requested test fails", async () => {
    const user = userEvent.setup();
    mocks.testModel.mockRejectedValueOnce(new Error("Test failed"));
    renderCard();
    expect(await screen.findByText("Primary")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add connection" }));
    await user.type(screen.getByLabelText("Name"), "Secondary");
    await user.type(screen.getByLabelText("Base URL"), "https://api.secondary.com/v1");
    await user.type(screen.getByLabelText("Model"), "secondary-model");
    await user.click(screen.getByRole("button", { name: "Save and test" }));

    expect(await screen.findByText("Test failed")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Add model connection" })).not.toBeInTheDocument();
    expect(screen.getByText("Secondary")).toBeInTheDocument();
    expect(mocks.saveModelSettings).toHaveBeenCalledOnce();
  });

  it("cancels deletion or confirms it immediately", async () => {
    const user = userEvent.setup();
    renderCard();
    expect(await screen.findByText("Primary")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Delete" }));
    const confirmation = screen.getByRole("dialog", { name: "Delete model connection?" });
    await user.click(within(confirmation).getByRole("button", { name: "Cancel" }));
    expect(mocks.saveModelSettings).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Delete" }));
    const reopened = screen.getByRole("dialog", { name: "Delete model connection?" });
    await user.click(within(reopened).getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(mocks.saveModelSettings).toHaveBeenCalledWith({ endpointId: "model-1", endpoints: [] }));
    expect(await screen.findByText("Model connection deleted.")).toBeInTheDocument();
  });
});
