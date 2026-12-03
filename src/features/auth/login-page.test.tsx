import { act, render, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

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

function renderLogin() {
  return render(
    <LocaleProvider locale="chinese">
      <LoginPage onAuthenticated={() => {}} showExpiredNotice={false} />
    </LocaleProvider>,
  );
}

describe("LoginPage deep-link bridge", () => {
  it("ignores non-URL payloads and forwards a callback URL exactly once", async () => {
    renderLogin();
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
  });
});
