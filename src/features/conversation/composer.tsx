import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { BookOpen, Paperclip, Send, SquarePlus, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ImportedFile, PromptCapabilities } from "@/lib/generated";

type CapabilitySource = "builtin" | "global" | "project";
// Native caret navigation needs editable text on both sides of an atomic inline token.
const COMPOSER_CARET_ANCHOR = "\uFEFF";
type CommandItem = {
  id: string;
  name: string;
  description: string;
  content: string;
  source: CapabilitySource;
};

function builtinCommands(dict: ComposerDict["builtin"]): CommandItem[] {
  return [
    {
      id: "builtin:create-skill",
      name: dict.createSkillName,
      description: dict.createSkillDescription,
      content: dict.createSkillContent,
      source: "builtin",
    },
  ];
}

export function Composer({
  projectDir,
  capabilitiesRevision,
  draft,
  importedFiles,
  referenceInsertionRevision,
  locked,
  hasApprovals,
  onChange,
  onSend,
  onImportFile,
}: {
  projectDir: string | null;
  capabilitiesRevision: number;
  draft: string;
  importedFiles: ImportedFile[] | null;
  referenceInsertionRevision: number;
  locked: boolean;
  hasApprovals: boolean;
  onChange: (value: string) => void;
  onSend: (skillIds: string[]) => void;
  onImportFile: () => void;
}) {
  const dict = useDictionary().conversation.composer;
  const inputRef = useRef<HTMLDivElement>(null);
  const [catalog, setCatalog] = useState<PromptCapabilities>({ commands: [], skills: [] });
  const [capabilityError, setCapabilityError] = useState<string | null>(null);
  const [selectedSkillIds, setSelectedSkillIds] = useState<string[]>([]);
  const [activeIndex, setActiveIndex] = useState(0);
  const [dismissed, setDismissed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setCatalog({ commands: [], skills: [] });
    setSelectedSkillIds([]);
    setCapabilityError(null);
    if (!projectDir) {
      return;
    }
    void (async () => {
      try {
        const next = await api.promptCapabilities();
        if (!cancelled) {
          setCatalog(next);
        }
      } catch (caught) {
        if (!cancelled) {
          setCapabilityError(errorMessage(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [projectDir, capabilitiesRevision]);

  const slashQuery = draft.startsWith("/") && !draft.includes("\n") ? draft.slice(1) : null;
  const query = slashQuery?.trim().toLowerCase() ?? "";
  const availableCommands = [...builtinCommands(dict.builtin), ...catalog.commands];
  const commands = availableCommands.filter(
    (command) => command.name.toLowerCase().includes(query) || command.id.toLowerCase().includes(query),
  );
  const activeCommand =
    availableCommands
      .filter((command) => draft.startsWith(command.content))
      .sort((left, right) => right.content.length - left.content.length)[0] ?? null;
  const skills = catalog.skills.filter(
    (skill) => skill.name.toLowerCase().includes(query) || skill.id.toLowerCase().includes(query),
  );
  const optionCount = commands.length + skills.length;
  const currentIndex = optionCount > 0 ? Math.min(activeIndex, optionCount - 1) : 0;
  const menuOpen = !locked && !dismissed && slashQuery !== null;
  const selectedSkills = catalog.skills.filter((skill) => selectedSkillIds.includes(skill.id));

  function selectCommand(command: CommandItem) {
    onChange(command.content);
    setDismissed(true);
    inputRef.current?.focus();
  }

  function selectOption(index: number) {
    if (index < commands.length) {
      selectCommand(commands[index]);
      return;
    }
    const skill = skills[index - commands.length];
    if (!skill) {
      return;
    }
    setSelectedSkillIds((current) => (current.includes(skill.id) ? current : [...current, skill.id]));
    onChange("");
    setDismissed(true);
    inputRef.current?.focus();
  }

  function send() {
    onSend(selectedSkillIds);
    setSelectedSkillIds([]);
  }

  return (
    <div className="space-y-2">
      {selectedSkills.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[10px] text-muted-foreground">{dict.loadedSkills}</span>
          {selectedSkills.map((skill) => (
            <span
              key={skill.id}
              className="inline-flex items-center gap-1 rounded-md border bg-accent/50 px-2 py-1 text-[11px]"
              title={skill.description}
            >
              <BookOpen className="size-3 text-muted-foreground" />
              {sourceLabel(skill.source, dict)} · {skill.name}
              <button
                type="button"
                className="text-muted-foreground hover:text-foreground"
                aria-label={`${dict.removeSkillAria}「${skill.name}」`}
                onClick={() => setSelectedSkillIds((current) => current.filter((id) => id !== skill.id))}
              >
                <X className="size-3" />
              </button>
            </span>
          ))}
        </div>
      )}

      <div className="relative">
        {menuOpen && (
          <div
            id="composer-capabilities"
            role="listbox"
            aria-label={dict.capabilitiesListAria}
            className="absolute inset-x-0 bottom-full z-20 mb-2 max-h-80 overflow-y-auto rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
          >
            {commands.length > 0 && (
              <CapabilityGroup label={dict.commandGroup}>
                {commands.map((command, index) => (
                  <CapabilityOption
                    key={command.id}
                    id={`composer-option-${index}`}
                    name={command.name}
                    description={command.description}
                    source={command.source}
                    active={index === currentIndex}
                    onHover={() => setActiveIndex(index)}
                    onSelect={() => selectOption(index)}
                    dict={dict}
                  />
                ))}
              </CapabilityGroup>
            )}
            {skills.length > 0 && (
              <CapabilityGroup label={dict.skillGroup}>
                {skills.map((skill, skillIndex) => {
                  const index = commands.length + skillIndex;
                  return (
                    <CapabilityOption
                      key={skill.id}
                      id={`composer-option-${index}`}
                      name={skill.name}
                      description={skill.description}
                      source={skill.source}
                      active={index === currentIndex}
                      onHover={() => setActiveIndex(index)}
                      onSelect={() => selectOption(index)}
                      dict={dict}
                    />
                  );
                })}
              </CapabilityGroup>
            )}
            {optionCount === 0 && (
              <p className="px-2 py-4 text-center text-[11px] text-muted-foreground">{dict.noMatch}</p>
            )}
            <p className="border-t px-2 pb-1 pt-1.5 text-[10px] text-muted-foreground">{dict.shortcutHint}</p>
          </div>
        )}

        <ComposerEditor
          inputRef={inputRef}
          draft={draft}
          command={activeCommand}
          importedFiles={importedFiles}
          referenceInsertionRevision={referenceInsertionRevision}
          referenceLabel={dict.importFile}
          placeholder={dict.placeholder}
          locked={locked}
          menuOpen={menuOpen}
          activeDescendant={menuOpen && optionCount > 0 ? `composer-option-${currentIndex}` : undefined}
          onChange={(value) => {
            onChange(value);
            setActiveIndex(0);
            setDismissed(false);
          }}
          onBlur={() => setDismissed(true)}
          onKeyDown={(event) => {
            if (menuOpen && event.key === "ArrowDown") {
              event.preventDefault();
              setActiveIndex((index) => (optionCount > 0 ? (index + 1) % optionCount : 0));
              return;
            }
            if (menuOpen && event.key === "ArrowUp") {
              event.preventDefault();
              setActiveIndex((index) => (optionCount > 0 ? (index - 1 + optionCount) % optionCount : 0));
              return;
            }
            if (menuOpen && event.key === "Escape") {
              event.preventDefault();
              setDismissed(true);
              return;
            }
            if (menuOpen && event.key === "Enter" && !event.metaKey && !event.ctrlKey) {
              event.preventDefault();
              selectOption(currentIndex);
              return;
            }
            if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
              event.preventDefault();
              send();
            }
          }}
        />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>{dict.footerHint}</span>
        <div className="flex items-center gap-2">
          <Button size="sm" variant="outline" disabled={locked} onClick={onImportFile}>
            <Paperclip />
            {dict.importFile}
          </Button>
          <Button size="sm" disabled={locked || hasApprovals || draft.trim().length === 0} onClick={send}>
            <Send />
            {dict.send}
          </Button>
        </div>
      </div>
      {capabilityError && <ErrorNotice variant="compact" message={capabilityError} />}
      {hasApprovals && <p className="text-xs text-muted-foreground">{dict.pendingApprovals}</p>}
    </div>
  );
}

function ComposerEditor({
  inputRef,
  draft,
  command,
  importedFiles,
  referenceInsertionRevision,
  referenceLabel,
  placeholder,
  locked,
  menuOpen,
  activeDescendant,
  onChange,
  onBlur,
  onKeyDown,
}: {
  inputRef: RefObject<HTMLDivElement | null>;
  draft: string;
  command: CommandItem | null;
  importedFiles: ImportedFile[] | null;
  referenceInsertionRevision: number;
  referenceLabel: string;
  placeholder: string;
  locked: boolean;
  menuOpen: boolean;
  activeDescendant: string | undefined;
  onChange: (value: string) => void;
  onBlur: () => void;
  onKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void;
}) {
  const lastInput = useRef<string | null>(null);
  const previousReferenceInsertionRevision = useRef(referenceInsertionRevision);

  useLayoutEffect(() => {
    const input = inputRef.current;
    const referenceInserted = previousReferenceInsertionRevision.current !== referenceInsertionRevision;
    previousReferenceInsertionRevision.current = referenceInsertionRevision;
    if (!input || lastInput.current === draft) {
      lastInput.current = null;
      return;
    }
    const focused = document.activeElement === input;
    renderComposerContent(input, draft, command, importedFiles, referenceLabel);
    if (referenceInserted) input.focus();
    if (focused || referenceInserted) moveCaretToEnd(input);
  }, [command?.content, command?.name, draft, importedFiles, inputRef, referenceInsertionRevision, referenceLabel]);

  return (
    <div className="relative">
      {draft.length === 0 && (
        <span className="pointer-events-none absolute left-3 top-2 text-sm text-muted-foreground">{placeholder}</span>
      )}
      <div
        ref={inputRef}
        role="textbox"
        aria-multiline="true"
        aria-label={placeholder}
        aria-expanded={menuOpen}
        aria-controls={menuOpen ? "composer-capabilities" : undefined}
        aria-activedescendant={activeDescendant}
        aria-disabled={locked}
        contentEditable={locked ? "false" : "plaintext-only"}
        suppressContentEditableWarning
        className={`min-h-24 w-full whitespace-pre-wrap break-words rounded-md border border-input bg-transparent px-3 py-2 font-mono text-sm shadow-sm transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring ${
          locked ? "cursor-not-allowed opacity-50" : ""
        }`}
        onInput={(event) => {
          const value = readComposerContent(event.currentTarget);
          lastInput.current = value;
          onChange(value);
        }}
        onBlur={onBlur}
        onKeyDown={onKeyDown}
      />
    </div>
  );
}

function renderComposerContent(
  input: HTMLDivElement,
  draft: string,
  command: CommandItem | null,
  importedFiles: ImportedFile[] | null,
  referenceLabel: string,
) {
  input.replaceChildren();
  let remaining = draft;
  if (command && draft.startsWith(command.content)) {
    const commandName = command.id === "builtin:create-skill" ? "Create Skill" : command.name;
    appendComposerToken(input, command.content, `[${commandName}]`, "command");
    remaining = draft.slice(command.content.length);
  }

  const referencePattern = /(?:\[引用\]|\[ref\]) importedFile:[^\s]+|(?:\[引用\]|\[ref\]) [^\n]+/g;
  let position = 0;
  for (const match of remaining.matchAll(referencePattern)) {
    const index = match.index;
    if (index > position) input.append(document.createTextNode(remaining.slice(position, index)));
    const filename = referenceFilename(match[0], importedFiles, referenceLabel);
    appendComposerToken(input, match[0], `[${filename}]`, "reference");
    position = index + match[0].length;
  }
  if (position < remaining.length) input.append(document.createTextNode(remaining.slice(position)));
}

function referenceFilename(raw: string, importedFiles: ImportedFile[] | null, fallback: string): string {
  const imported = raw.match(/importedFile:([^@\s]+)@([^\s]+)/);
  if (imported) {
    return (
      importedFiles?.find((file) => file.importedFileId === imported[1] && file.contentHash === imported[2])
        ?.filename ?? fallback
    );
  }
  const path = raw.replace(/^(?:\[引用\]|\[ref\])\s*/, "");
  return path.split(/[\\/]/).pop() || fallback;
}

function appendComposerToken(input: HTMLDivElement, raw: string, label: string, kind: "command" | "reference") {
  input.append(document.createTextNode(COMPOSER_CARET_ANCHOR));
  const token = document.createElement("span");
  token.contentEditable = "false";
  token.dataset.composerRaw = raw;
  token.dataset.composerToken = kind;
  token.title = raw;
  token.className = "font-sans font-semibold text-foreground";
  token.textContent = label;
  input.append(token, document.createTextNode(COMPOSER_CARET_ANCHOR));
}

function readComposerContent(input: HTMLDivElement): string {
  function read(node: Node): string {
    if (node.nodeType === Node.TEXT_NODE) return (node.textContent ?? "").replaceAll(COMPOSER_CARET_ANCHOR, "");
    if (!(node instanceof HTMLElement)) return "";
    const raw = node.dataset.composerRaw;
    if (raw !== undefined) return raw;
    if (node.tagName === "BR") return node.parentNode?.childNodes.length === 1 ? "" : "\n";
    const content = Array.from(node.childNodes).map(read).join("");
    const block = node !== input && (node.tagName === "DIV" || node.tagName === "P");
    return block && node.previousSibling ? `\n${content}` : content;
  }
  return Array.from(input.childNodes).map(read).join("");
}

function moveCaretToEnd(input: HTMLDivElement) {
  const selection = window.getSelection();
  if (!selection) return;
  const range = document.createRange();
  range.selectNodeContents(input);
  range.collapse(false);
  selection.removeAllRanges();
  selection.addRange(range);
}

function CapabilityGroup({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <section>
      <p className="px-2 pb-1 pt-1.5 text-[10px] text-muted-foreground">{label}</p>
      {children}
    </section>
  );
}

function CapabilityOption({
  id,
  name,
  description,
  source,
  active,
  onHover,
  onSelect,
  dict,
}: {
  id: string;
  name: string;
  description: string;
  source: CapabilitySource;
  active: boolean;
  onHover: () => void;
  onSelect: () => void;
  dict: ComposerDict;
}) {
  return (
    <button
      id={id}
      type="button"
      role="option"
      aria-selected={active}
      className={`flex w-full items-start gap-2 rounded-sm px-2 py-2 text-left ${
        active ? "bg-accent text-accent-foreground" : "hover:bg-accent/60"
      }`}
      onMouseDown={(event) => event.preventDefault()}
      onMouseEnter={onHover}
      onClick={onSelect}
    >
      {source === "builtin" ? (
        <SquarePlus className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
      ) : (
        <BookOpen className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
      )}
      <span className="min-w-0 flex-1">
        <span className="block text-xs font-medium">{name}</span>
        <span className="mt-0.5 block text-[11px] text-muted-foreground">{description}</span>
      </span>
      <span className="shrink-0 text-[10px] text-muted-foreground">{sourceLabel(source, dict)}</span>
    </button>
  );
}

type ComposerDict = ReturnType<typeof useDictionary>["conversation"]["composer"];

function sourceLabel(source: CapabilitySource, dict: ComposerDict): string {
  if (source === "builtin") {
    return dict.sourceBuiltin;
  }
  return source === "project" ? dict.sourceProject : dict.sourceGlobal;
}
