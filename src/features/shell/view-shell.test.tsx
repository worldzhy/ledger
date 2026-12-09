import { fireEvent, render, screen } from "@testing-library/react";
import { beforeAll, describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

import { ViewShell } from "./view-shell";

function shell(inspectorWide: boolean) {
  return (
    <LocaleProvider locale="english">
      <ViewShell
        side={<div>Side</div>}
        main={<div>Main</div>}
        inspector={<div>Inspector</div>}
        inspectorWide={inspectorWide}
      />
    </LocaleProvider>
  );
}

beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, "setPointerCapture", {
    configurable: true,
    value: () => undefined,
  });
});

describe("ViewShell", () => {
  it("switches between independent default and DAG inspector widths", () => {
    const view = render(shell(false));
    const inspector = screen.getByTestId("inspector");

    expect(inspector).toHaveStyle({ width: "420px" });
    expect(inspector).toHaveAttribute("data-width-mode", "default");

    view.rerender(shell(true));
    expect(inspector).toHaveStyle({ width: "720px" });
    expect(inspector).toHaveAttribute("data-width-mode", "dag");

    view.rerender(shell(false));
    expect(inspector).toHaveStyle({ width: "420px" });
  });

  it("remembers the dragged DAG width and leaves room for the main pane", () => {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1440);
    const view = render(shell(true));
    const inspector = screen.getByTestId("inspector");
    const splitter = screen.getByRole("separator", { name: "Resize right pane" });

    expect(inspector).toHaveStyle({ maxWidth: "calc(100% - 696px)" });

    fireEvent.pointerDown(splitter, { pointerId: 1, clientX: 800 });
    fireEvent.pointerMove(splitter, { pointerId: 1, clientX: 700 });

    expect(inspector).toHaveStyle({ width: "728px" });
    expect(inspector).not.toHaveClass("transition-[width]");

    fireEvent.pointerMove(splitter, { pointerId: 1, clientX: 760 });
    fireEvent.pointerUp(splitter, { pointerId: 1, clientX: 760 });

    expect(inspector).toHaveStyle({ width: "668px" });
    expect(inspector).toHaveClass("transition-[width]");

    view.rerender(shell(false));
    expect(inspector).toHaveStyle({ width: "420px" });
    view.rerender(shell(true));
    expect(inspector).toHaveStyle({ width: "668px" });
  });

  it("caps the dragged side width so the main pane keeps its minimum", () => {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1440);
    render(shell(true));
    const aside = screen.getByText("Side").closest("aside");
    const splitter = screen.getByRole("separator", { name: "Resize left pane" });

    expect(aside).toHaveStyle({ width: "288px" });

    fireEvent.pointerDown(splitter, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(splitter, { pointerId: 1, clientX: 5000 });

    // 1440 total - 16 padding - 400 main - 8 splitters - 720 inspector.
    expect(aside).toHaveStyle({ width: "296px" });

    fireEvent.pointerMove(splitter, { pointerId: 1, clientX: 4990 });
    fireEvent.pointerUp(splitter, { pointerId: 1, clientX: 4990 });
    expect(aside).toHaveStyle({ width: "286px" });
  });
});
