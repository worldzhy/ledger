import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

import { SideFooter } from "./conversation-view";

function renderSideFooter(name: string | null, email: string | null) {
  return render(
    <LocaleProvider locale="english">
      <SideFooter disabled={false} name={name} email={email} activeSection={null} onSelectSection={() => undefined} />
    </LocaleProvider>,
  );
}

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
