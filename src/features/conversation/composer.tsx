import { useEffect, useRef, useState } from "react";
import { BookOpen, Paperclip, Send, SquarePlus, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { PromptCapabilities } from "@/lib/generated";

type CapabilitySource = "builtin" | "global" | "project";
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
      id: "builtin:create-task",
      name: dict.createTaskName,
      description: dict.createTaskDescription,
      content: dict.createTaskContent,
      source: "builtin",
    },
    {
      id: "builtin:create-skill",
      name: dict.createSkillName,
      description: dict.createSkillDescription,
      content: dict.createSkillContent,
      source: "builtin",
    },
    {
      // Restore opens an in-flow card instead of filling the draft — see
      // selectCommand. Content is unused but required by the type.
      id: "builtin:restore-backup",
      name: dict.restoreName,
      description: dict.restoreDescription,
      content: "",
      source: "builtin",
    },
  ];
}

export function Composer({
  projectDir,
  capabilitiesRevision,
  draft,
  locked,
  hasApprovals,
  onChange,
  onSend,
  onImportFile,
  onOpenRestoreCard,
}: {
  projectDir: string | null;
  capabilitiesRevision: number;
  draft: string;
  locked: boolean;
  hasApprovals: boolean;
  onChange: (value: string) => void;
  onSend: (skillIds: string[]) => void;
  onImportFile: () => void;
  onOpenRestoreCard: () => void;
}) {
  const dict = useDictionary().conversation.composer;
  const inputRef = useRef<HTMLTextAreaElement>(null);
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
  const commands = [...builtinCommands(dict.builtin), ...catalog.commands].filter(
    (command) => command.name.toLowerCase().includes(query) || command.id.toLowerCase().includes(query),
  );
  const skills = catalog.skills.filter(
    (skill) => skill.name.toLowerCase().includes(query) || skill.id.toLowerCase().includes(query),
  );
  const optionCount = commands.length + skills.length;
  const currentIndex = optionCount > 0 ? Math.min(activeIndex, optionCount - 1) : 0;
  const menuOpen = !locked && !dismissed && slashQuery !== null;
  const selectedSkills = catalog.skills.filter((skill) => selectedSkillIds.includes(skill.id));

  function selectCommand(command: CommandItem) {
    // Restore opens an in-flow card instead of filling the draft.
    if (command.id === "builtin:restore-backup") {
      onChange("");
      setDismissed(true);
      onOpenRestoreCard();
      return;
    }
    onChange(command.content);
    setDismissed(true);
    inputRef.current?.focus();
    inputRef.current?.setSelectionRange(command.content.length, command.content.length);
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

        <Textarea
          ref={inputRef}
          value={draft}
          placeholder={dict.placeholder}
          disabled={locked}
          aria-expanded={menuOpen}
          aria-controls={menuOpen ? "composer-capabilities" : undefined}
          aria-activedescendant={menuOpen && optionCount > 0 ? `composer-option-${currentIndex}` : undefined}
          onChange={(event) => {
            onChange(event.target.value);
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
