import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { AppSnapshot } from "@/lib/generated";
import type { AuthSnapshot } from "@/lib/bindings";

const mocks = vi.hoisted(() => ({
  listeners: new Map<string, (event: { payload: string }) => void>(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, callback: (event: { payload: string }) => void) => {
    mocks.listeners.set(name, callback);
    return () => {
      mocks.listeners.delete(name);
    };
  }),
}));

vi.mock("@/lib/api", () => ({
  api: {
    snapshot: vi.fn(),
    oauthStatus: vi.fn(),
  },
  commandError: (error: unknown) => ({ message: String(error), retryable: false }),
}));

vi.mock("@/features/auth/login-page", () => ({
  LoginPage: ({
    showExpiredNotice,
    onAuthenticated,
  }: {
    showExpiredNotice: boolean;
    onAuthenticated: (auth: AuthSnapshot) => void;
  }) => (
    <button
      data-testid="login-page"
      data-expired={showExpiredNotice}
      onClick={() =>
        onAuthenticated({
          loggedIn: true,
          accountId: "account-1",
          name: "Test User",
          email: "test@example.com",
          scope: "openid",
          accessExpired: false,
        })
      }
    />
  ),
}));

import App from "./App";
import { api } from "@/lib/api";

describe("App authentication expiry", () => {
  beforeEach(() => {
    mocks.listeners.clear();
    vi.mocked(api.snapshot).mockReset();
    vi.mocked(api.oauthStatus).mockReset();
    vi.mocked(api.snapshot)
      .mockImplementationOnce(async () => ({ locale: "english" }) as AppSnapshot)
      .mockImplementation(() => new Promise<AppSnapshot>(() => {}));
    vi.mocked(api.oauthStatus).mockResolvedValue({
      loggedIn: true,
      accountId: "account-1",
      name: "Test User",
      email: "test@example.com",
      scope: "account.read",
      accessExpired: false,
    });
  });

  it("uses the callback snapshot without re-probing the keychain", async () => {
    vi.mocked(api.oauthStatus).mockResolvedValue({
      loggedIn: false,
      accountId: null,
      name: null,
      email: null,
      scope: null,
      accessExpired: false,
    });
    render(<App />);

    fireEvent.click(await screen.findByTestId("login-page"));

    expect(await screen.findByRole("banner")).toBeInTheDocument();
    expect(screen.queryByTestId("login-page")).not.toBeInTheDocument();
    expect(api.oauthStatus).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["refresh-failed", true],
    ["persist-failed", true],
    ["logout", false],
  ])("closes the main shell on %s without re-probing the keychain", async (reason, expired) => {
    render(<App />);
    expect(await screen.findByRole("banner")).toBeInTheDocument();
    await waitFor(() => expect(mocks.listeners.has("oauth://auth-expired")).toBe(true));

    act(() => {
      mocks.listeners.get("oauth://auth-expired")?.({ payload: reason });
    });

    expect(await screen.findByTestId("login-page")).toHaveAttribute("data-expired", String(expired));
    expect(screen.queryByRole("banner")).not.toBeInTheDocument();
    expect(api.oauthStatus).toHaveBeenCalledTimes(1);
  });
});
