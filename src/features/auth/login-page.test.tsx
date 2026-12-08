import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { AuthSnapshot } from "@/lib/bindings";

const { listeners } = vi.hoisted(() => ({
  listeners: {} as Record<string, (event: { payload: string }) => void>,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: (event: { payload: string }) => void) => {
    listeners[name] = handler;
    return () => {
      delete listeners[name];
    };
  }),
}));
vi.mock("@tauri-apps/plugin-shell", () => ({
  open: vi.fn(async () => undefined),
}));
vi.mock("@/lib/api", () => ({
  api: {
    oauthStartLogin: vi.fn(),
    oauthHandleCallback: vi.fn(async () => ({})),
  },
  commandError: (error: unknown) => ({
    message: error instanceof Error ? error.message : String(error),
    retryable: false,
  }),
}));

import { api } from "@/lib/api";

import { LoginPage } from "./login-page";

const CALLBACK_URL = "ledger://oauth/callback?code=abc&state=xyz";
const AUTH_SNAPSHOT: AuthSnapshot = {
  loggedIn: true,
  accountId: "account-1",
  name: "Test User",
  email: "test@example.com",
  scope: "openid",
  accessExpired: false,
};

function renderLogin(onAuthenticated: (auth: AuthSnapshot) => void = () => {}) {
  return render(
    <LocaleProvider locale="chinese">
      <LoginPage onAuthenticated={onAuthenticated} showExpiredNotice={false} />
    </LocaleProvider>,
  );
}

describe("LoginPage deep-link bridge", () => {
  beforeEach(() => {
    vi.mocked(api.oauthHandleCallback).mockReset();
    vi.mocked(api.oauthHandleCallback).mockResolvedValue(AUTH_SNAPSHOT);
  });
  it("ignores non-URL payloads and forwards a callback URL exactly once", async () => {
    const onAuthenticated = vi.fn();
    renderLogin(onAuthenticated);
    await waitFor(() => expect(listeners["oauth://deep-link"]).toBeTypeOf("function"));

    // A completion marker must not re-enter the callback command (NRM-09).
    await act(async () => {
      listeners["oauth://deep-link"]({ payload: "done" });
    });
    expect(api.oauthHandleCallback).not.toHaveBeenCalled();

    await act(async () => {
      listeners["oauth://deep-link"]({ payload: CALLBACK_URL });
    });
    expect(api.oauthHandleCallback).toHaveBeenCalledTimes(1);
    expect(api.oauthHandleCallback).toHaveBeenCalledWith(CALLBACK_URL);
    expect(onAuthenticated).toHaveBeenCalledWith(AUTH_SNAPSHOT);
  });

  it("shows immediate progress while the callback is being processed", async () => {
    let resolveCallback: (auth: AuthSnapshot) => void = () => {};
    vi.mocked(api.oauthHandleCallback).mockReturnValueOnce(
      new Promise((resolve) => {
        resolveCallback = resolve;
      }),
    );
    renderLogin();
    await waitFor(() => expect(listeners["oauth://deep-link"]).toBeTypeOf("function"));

    act(() => {
      listeners["oauth://deep-link"]({ payload: CALLBACK_URL });
    });

    expect(screen.getByRole("button")).toBeDisabled();
    expect(screen.getByRole("button")).toHaveTextContent("正在登录…");

    await act(async () => {
      resolveCallback(AUTH_SNAPSHOT);
      await Promise.resolve();
    });
  });
});
