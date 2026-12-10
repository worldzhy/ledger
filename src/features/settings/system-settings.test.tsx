import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import type { AppSnapshot } from "@/lib/generated";

import { SystemSettings } from "./system-settings";

const mocks = vi.hoisted(() => ({ pickDirectory: vi.fn() }));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.pickDirectory }));
vi.mock("@/lib/api", () => ({ api: { setLanguage: vi.fn() } }));
vi.mock("./language-card", () => ({ LanguageCard: () => null }));
vi.mock("./settings-panel", () => ({
  SettingsPanel: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

describe("SystemSettings General", () => {
  beforeEach(() => {
    mocks.pickDirectory.mockReset().mockResolvedValue("/new/projects");
  });

  it("owns the projects root picker and submits only the selected directory", async () => {
    const user = userEvent.setup();
    const onSetProjectsRoot = vi.fn();
    render(
      <LocaleProvider locale="english">
        <SystemSettings
          section="general"
          snapshot={{ projectsRoot: "/old/projects", language: "english" } as AppSnapshot}
          disabled={false}
          capabilitiesRevision={0}
          onRefresh={vi.fn()}
          onSelectEngine={vi.fn()}
          onSetProjectsRoot={onSetProjectsRoot}
          onPrepareEnvironment={vi.fn()}
          onClose={vi.fn()}
        />
      </LocaleProvider>,
    );

    expect(screen.getByLabelText("Projects root")).toHaveValue("/old/projects");
    await user.click(screen.getByRole("button", { name: "Change" }));

    await waitFor(() => expect(onSetProjectsRoot).toHaveBeenCalledWith("/new/projects"));
    expect(mocks.pickDirectory).toHaveBeenCalledWith({
      directory: true,
      multiple: false,
      title: "Choose projects root",
    });
  });
});
