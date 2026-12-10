import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

import { ProjectSelector } from "./project-selector";

function renderSelector(overrides?: {
  projects?: string[];
  onCreate?: (name: string, example?: string) => Promise<void>;
  onRemove?: (path: string) => Promise<string | null>;
  onSelect?: (path: string) => void;
}) {
  const props = {
    projects: overrides?.projects ?? ["/workspace/demo"],
    value: null,
    onCreate: overrides?.onCreate ?? vi.fn(async () => {}),
    onRemove: overrides?.onRemove ?? vi.fn(async () => null),
    onSelect: overrides?.onSelect ?? vi.fn(),
  };
  render(
    <LocaleProvider locale="english">
      <ProjectSelector {...props} />
    </LocaleProvider>,
  );
  return props;
}

describe("ProjectSelector", () => {
  it("creates from a project name without exposing a path input", async () => {
    const user = userEvent.setup();
    const onCreate = vi.fn(async () => {});
    renderSelector({ onCreate });

    await user.click(screen.getByRole("button", { name: "No project selected" }));
    await user.click(screen.getByRole("button", { name: "New project" }));
    expect(screen.queryByPlaceholderText("Project path…")).not.toBeInTheDocument();
    await user.type(screen.getByPlaceholderText("Project name…"), "new-demo");
    await user.click(screen.getByRole("button", { name: "Confirm" }));

    expect(onCreate).toHaveBeenCalledWith("new-demo");
  });

  it("requires the exact full name and archives the selected duplicate by its original path", async () => {
    const user = userEvent.setup();
    const onRemove = vi.fn(async () => null);
    const onSelect = vi.fn();
    const { projects } = renderSelector({ projects: ["/one/demo", "/two/demo"], onRemove, onSelect });

    await user.click(screen.getByRole("button", { name: "No project selected" }));
    await user.click(screen.getAllByRole("button", { name: "Delete project demo" })[1]);
    const input = screen.getByLabelText("Type the full project name to confirm");
    const confirm = screen.getByRole("button", { name: "Delete project" });

    expect(confirm).toBeDisabled();
    await user.type(input, projects[1]);
    expect(confirm).toBeDisabled();
    await user.clear(input);
    await user.type(input, "Demo");
    expect(confirm).toBeDisabled();
    await user.clear(input);
    await user.type(input, "demo");
    expect(confirm).toBeEnabled();
    await user.click(confirm);

    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("/two/demo"));
    expect(onRemove).toHaveBeenCalledTimes(1);
    expect(onSelect).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(screen.queryByLabelText("Type the full project name to confirm")).not.toBeInTheDocument(),
    );
  });

  it("cancels deletion and retains the form after a failure", async () => {
    const user = userEvent.setup();
    const onRemove = vi.fn(async () => "archive failed");
    renderSelector({ onRemove });

    await user.click(screen.getByRole("button", { name: "No project selected" }));
    await user.click(screen.getByRole("button", { name: "Delete project demo" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onRemove).not.toHaveBeenCalled();
    expect(screen.getAllByRole("button", { name: "Delete project demo" })).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Delete project demo" }));
    await user.type(screen.getByLabelText("Type the full project name to confirm"), "demo");
    await user.click(screen.getByRole("button", { name: "Delete project" }));

    await waitFor(() => expect(onRemove).toHaveBeenCalledWith("/workspace/demo"));
    expect(screen.getByLabelText("Type the full project name to confirm")).toHaveValue("demo");
  });

  it("prevents repeated submission while archiving is pending", async () => {
    const user = userEvent.setup();
    let finish: ((value: string | null) => void) | undefined;
    const onRemove = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          finish = resolve;
        }),
    );
    renderSelector({ onRemove });

    await user.click(screen.getByRole("button", { name: "No project selected" }));
    await user.click(screen.getByRole("button", { name: "Delete project demo" }));
    const input = screen.getByLabelText("Type the full project name to confirm");
    await user.type(input, "demo{Enter}");

    expect(screen.getByRole("button", { name: "Deleting…" })).toBeDisabled();
    expect(input).toBeDisabled();
    await user.keyboard("{Enter}");
    expect(onRemove).toHaveBeenCalledTimes(1);

    finish?.(null);
    await waitFor(() =>
      expect(screen.queryByLabelText("Type the full project name to confirm")).not.toBeInTheDocument(),
    );
  });
});
