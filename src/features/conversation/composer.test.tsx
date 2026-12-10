import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

import { Composer } from "./composer";

function renderComposer(initialDraft: string) {
  const onChange = vi.fn();

  function Harness() {
    const [draft, setDraft] = useState(initialDraft);
    return (
      <LocaleProvider locale="chinese">
        <Composer
          projectDir={null}
          capabilitiesRevision={0}
          draft={draft}
          locked={false}
          hasApprovals={false}
          onChange={(value) => {
            onChange(value);
            setDraft(value);
          }}
          onSend={vi.fn()}
          onImportFile={vi.fn()}
        />
      </LocaleProvider>
    );
  }

  render(<Harness />);
  return { onChange };
}

describe("Composer", () => {
  it("shows a prominent reference label while preserving the complete reference", () => {
    const reference = "[引用] importedFile:file-1@abc123";
    const { onChange } = renderComposer(reference);
    const editor = screen.getByRole("textbox");
    const token = within(editor).getByText("引用文件");

    expect(token).toHaveAttribute("data-composer-token", "reference");
    expect(token).toHaveClass("font-semibold");
    expect(token).toHaveAttribute("title", reference);
    expect(editor).not.toHaveTextContent("importedFile:file-1@abc123");

    editor.append(document.createTextNode(" 对比这个文件"));
    fireEvent.input(editor);

    expect(onChange).toHaveBeenLastCalledWith(`${reference} 对比这个文件`);
    expect(editor).toHaveTextContent("对比这个文件");
  });

  it("shows a slash command label without dropping its prompt or later input", async () => {
    const user = userEvent.setup();
    const { onChange } = renderComposer("/");

    await user.click(screen.getByRole("option", { name: /创建技能/ }));
    const prompt = onChange.mock.calls[0][0] as string;
    const editor = screen.getByRole("textbox");
    const token = screen.getByText("/ 创建技能");

    expect(token).toHaveAttribute("data-composer-token", "command");
    expect(token).toHaveClass("font-semibold");
    expect(token).toHaveAttribute("title", prompt);
    expect(editor).not.toHaveTextContent("skill_create");

    editor.append(document.createTextNode(" 帮我整理每周复盘"));
    fireEvent.input(editor);

    expect(onChange).toHaveBeenLastCalledWith(`${prompt} 帮我整理每周复盘`);
    expect(editor).toHaveTextContent("帮我整理每周复盘");
  });
});
