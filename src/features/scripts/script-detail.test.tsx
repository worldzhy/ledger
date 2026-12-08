import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";
import { api } from "@/lib/api";

import { ScriptDetail } from "./script-detail";
import type { ScriptSelection } from "./script-selection";

const selection: ScriptSelection = {
  kind: "declared",
  taskId: "task-1",
  taskName: "Monthly report",
  script: {
    nodeId: "transform-1",
    name: "summarize-orders",
    language: "sql",
    code: "SELECT customer_id,\n       SUM(amount)\nFROM orders\nGROUP BY customer_id",
    path: null,
  },
};

describe("ScriptDetail", () => {
  it("shows the complete source and returns to the previous context", async () => {
    const onClose = vi.fn();
    render(
      <LocaleProvider locale="english">
        <ScriptDetail selection={selection} onClose={onClose} />
      </LocaleProvider>,
    );

    expect(document.querySelector("code")?.textContent).toBe(
      selection.kind === "declared" ? selection.script.code : "",
    );
    expect(screen.getByText("Monthly report")).toBeInTheDocument();
    expect(screen.getByText("transform-1")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("copies the full source and keeps the result visible", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(
      <LocaleProvider locale="english">
        <ScriptDetail selection={selection} onClose={() => undefined} />
      </LocaleProvider>,
    );

    await userEvent.click(screen.getByRole("button", { name: "Copy" }));

    expect(writeText).toHaveBeenCalledWith(selection.kind === "declared" ? selection.script.code : "");
    expect(await screen.findByRole("status")).toHaveTextContent("Script copied successfully.");
  });

  it("loads file-backed scripts from their workspace path", async () => {
    const readArtifact = vi.spyOn(api, "readArtifact").mockResolvedValue({
      path: "scripts/resolve.py",
      kind: "text",
      bytes: 24,
      truncated: false,
      text: "print('from workspace')",
      headers: [],
      rows: [],
    });
    const fileSelection: ScriptSelection = {
      ...selection,
      script: {
        nodeId: "transform-file",
        name: "transform-file",
        language: "python",
        code: "",
        path: "scripts/resolve.py",
      },
    };
    render(
      <LocaleProvider locale="english">
        <ScriptDetail selection={fileSelection} onClose={() => undefined} />
      </LocaleProvider>,
    );

    expect(await screen.findByText("print('from workspace')")).toBeInTheDocument();
    expect(screen.getByText("scripts/resolve.py")).toBeInTheDocument();
    expect(readArtifact).toHaveBeenCalledWith("scripts/resolve.py");
    readArtifact.mockRestore();
  });
});
