import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import { LocaleProvider } from "@/i18n/locale";

import { Composer } from "./composer";

const importedFile = {
  importedFileId: "file-1",
  filename: "accounts.xlsx",
  contentHash: "abc123",
  sizeBytes: 100,
  format: "xlsx",
  importedAt: "2026-12-10T00:00:00Z",
};

function renderComposer(initialDraft: string) {
  const onChange = vi.fn();
  const controls = { insertReference: (_text: string) => {} };

  function Harness() {
    const [draft, setDraft] = useState(initialDraft);
    const [referenceInsertionRevision, setReferenceInsertionRevision] = useState(0);
    controls.insertReference = (text) => {
      setDraft((current) => (current ? `${current}\n${text} ` : `${text} `));
      setReferenceInsertionRevision((current) => current + 1);
    };
    return (
      <LocaleProvider locale="chinese">
        <Composer
          projectDir={null}
          capabilitiesRevision={0}
          draft={draft}
          importedFiles={[importedFile]}
          referenceInsertionRevision={referenceInsertionRevision}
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
  return { onChange, controls };
}

describe("Composer", () => {
  it("shows a prominent reference label while preserving the complete reference", () => {
    const reference = "[引用] importedFile:file-1@abc123";
    const { onChange } = renderComposer(reference);
    const editor = screen.getByRole("textbox");
    const token = within(editor).getByText("[accounts.xlsx]");

    expect(token).toHaveAttribute("data-composer-token", "reference");
    expect(token).toHaveClass("font-semibold");
    expect(token).toHaveAttribute("title", reference);
    expect(editor).not.toHaveTextContent("importedFile:file-1@abc123");

    editor.append(document.createTextNode(" 对比这个文件"));
    fireEvent.input(editor);

    expect(onChange).toHaveBeenLastCalledWith(`${reference} 对比这个文件`);
    expect(editor).toHaveTextContent("对比这个文件");
  });

  it("focuses the caret one space after an inserted reference", () => {
    const { controls } = renderComposer("");

    act(() => controls.insertReference("[引用] importedFile:file-1@abc123"));

    const editor = screen.getByRole("textbox");
    const selection = window.getSelection();
    expect(editor).toHaveFocus();
    expect(editor.textContent?.replaceAll("\uFEFF", "")).toBe("[accounts.xlsx] ");
    expect(editor.lastChild?.textContent).toBe(" ");
    expect(selection?.anchorNode).toBe(editor);
    expect(selection?.anchorOffset).toBe(editor.childNodes.length);
  });

  it("shows a slash command label without dropping its prompt or later input", async () => {
    const user = userEvent.setup();
    const { onChange } = renderComposer("/");

    await user.click(screen.getByRole("option", { name: /创建技能/ }));
    const prompt = onChange.mock.calls[0][0] as string;
    const editor = screen.getByRole("textbox");
    const token = screen.getByText("[Create Skill]");

    expect(token).toHaveAttribute("data-composer-token", "command");
    expect(token).toHaveClass("font-semibold");
    expect(token).toHaveAttribute("title", prompt);
    expect(token.previousSibling?.nodeType).toBe(Node.TEXT_NODE);
    expect(token.previousSibling?.textContent).toBe("\uFEFF");
    expect(token.nextSibling?.nodeType).toBe(Node.TEXT_NODE);
    expect(token.nextSibling?.textContent).toBe("\uFEFF");
    expect(editor).not.toHaveTextContent("skill_create");

    editor.append(document.createTextNode(" 帮我整理每周复盘"));
    fireEvent.input(editor);

    expect(onChange).toHaveBeenLastCalledWith(`${prompt} 帮我整理每周复盘`);
    expect(editor).toHaveTextContent("帮我整理每周复盘");
  });
});
