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

const BUILTIN_COMMANDS: CommandItem[] = [
  {
    id: "builtin:create-task",
    name: "创建任务",
    description: "把成功运行固化为可重复任务",
    content:
      "请把当前流程固化为可重复任务。如果还没有成功且通过校验的运行，先完成并运行一次；然后用该运行返回的 runId 调用 task_create，并给出简洁的任务名称。如我需要复核，请同时确认复核声明。任务目标：",
    source: "builtin",
  },
  {
    id: "builtin:create-skill",
    name: "创建技能",
    description: "由 Agent 生成并保存全局或项目技能",
    content:
      "请根据我的需求创建一个技能。请生成名称、slug、描述和完整 Markdown 正文，并调用 skill_create 保存。若我没有明确说明保存为“全局技能”还是“项目技能”，先询问我，不要自行默认。不要覆盖同名技能。我的需求：",
    source: "builtin",
  },
];

export function Composer({
  workspace,
  capabilitiesRevision,
  draft,
  locked,
  hasApprovals,
  onChange,
  onSend,
  onImportFile,
}: {
  workspace: string | null;
  capabilitiesRevision: number;
  draft: string;
  locked: boolean;
  hasApprovals: boolean;
  onChange: (value: string) => void;
  onSend: (skillIds: string[]) => void;
  onImportFile: () => void;
}) {
  const copy = useDictionary().conversation.composer;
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
    if (!workspace) {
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
  }, [workspace, capabilitiesRevision]);

  const slashQuery = draft.startsWith("/") && !draft.includes("\n") ? draft.slice(1) : null;
  const query = slashQuery?.trim().toLowerCase() ?? "";
  const commands = [...BUILTIN_COMMANDS, ...catalog.commands].filter(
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
          <span className="text-[10px] text-muted-foreground">{copy.loadedSkills}</span>
          {selectedSkills.map((skill) => (
            <span
              key={skill.id}
              className="inline-flex items-center gap-1 rounded-md border bg-accent/50 px-2 py-1 text-[11px]"
              title={skill.description}
            >
              <BookOpen className="size-3 text-muted-foreground" />
              {sourceLabel(skill.source, copy)} · {skill.name}
              <button
                type="button"
                className="text-muted-foreground hover:text-foreground"
                aria-label={`${copy.removeSkillAria}「${skill.name}」`}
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
            aria-label={copy.capabilitiesListAria}
            className="absolute inset-x-0 bottom-full z-20 mb-2 max-h-80 overflow-y-auto rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
          >
            {commands.length > 0 && (
              <CapabilityGroup label={copy.commandGroup}>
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
                    copy={copy}
                  />
                ))}
              </CapabilityGroup>
            )}
            {skills.length > 0 && (
              <CapabilityGroup label={copy.skillGroup}>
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
                      copy={copy}
                    />
                  );
                })}
              </CapabilityGroup>
            )}
            {optionCount === 0 && (
              <p className="px-2 py-4 text-center text-[11px] text-muted-foreground">{copy.noMatch}</p>
            )}
            <p className="border-t px-2 pb-1 pt-1.5 text-[10px] text-muted-foreground">{copy.shortcutHint}</p>
          </div>
        )}

        <Textarea
          ref={inputRef}
          value={draft}
          placeholder={copy.placeholder}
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
        <span>⌘/Ctrl + Enter 发送 · 引用文件会复制到工作区 imports/</span>
        <div className="flex items-center gap-2">
          <Button size="sm" variant="outline" disabled={locked} onClick={onImportFile}>
            <Paperclip />
            {copy.importFile}
          </Button>
          <Button size="sm" disabled={locked || hasApprovals || draft.trim().length === 0} onClick={send}>
            <Send />
            {copy.send}
          </Button>
        </div>
      </div>
      {capabilityError && <ErrorNotice variant="compact" message={capabilityError} />}
      {hasApprovals && <p className="text-xs text-muted-foreground">{copy.pendingApprovals}</p>}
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
  copy,
}: {
  id: string;
  name: string;
  description: string;
  source: CapabilitySource;
  active: boolean;
  onHover: () => void;
  onSelect: () => void;
  copy: Record<string, string>;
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
      <span className="shrink-0 text-[10px] text-muted-foreground">{sourceLabel(source, copy)}</span>
    </button>
  );
}

function sourceLabel(source: CapabilitySource, copy: Record<string, string>): string {
  if (source === "builtin") {
    return copy.sourceBuiltin;
  }
  return source === "project" ? copy.sourceProject : copy.sourceGlobal;
}
