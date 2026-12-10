import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Plus, Sparkles, Trash2 } from "lucide-react";

import { Input } from "@/components/ui/input";
import { useDictionary } from "@/i18n/locale";
import { projectName } from "@/lib/labels";
import { cn } from "@/lib/utils";

type Props = {
  projects: string[];
  value: string | null;
  disabled?: boolean;
  onCreate: (name: string, example?: string) => void | Promise<void>;
  onRemove: (path: string) => Promise<string | null>;
  onSelect: (path: string) => void;
};

export function ProjectSelector({ projects, value, disabled, onCreate, onRemove, onSelect }: Props) {
  const dict = useDictionary().conversation.projectSelector;
  const [open, setOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [removingPath, setRemovingPath] = useState<string | null>(null);
  const [removeName, setRemoveName] = useState("");
  const [pending, setPending] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const createInputRef = useRef<HTMLInputElement>(null);
  const removeInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (creating) createInputRef.current?.focus();
    if (removingPath) removeInputRef.current?.focus();
  }, [creating, removingPath]);

  useEffect(() => {
    if (!open) return;
    const handler = (event: MouseEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) {
        setOpen(false);
        resetForm();
      }
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [open]);

  const display = value ? projectName(value) : dict.noneSelected;
  const removingName = removingPath ? projectName(removingPath) : null;

  function resetForm() {
    setCreating(false);
    setName("");
    setRemovingPath(null);
    setRemoveName("");
  }

  async function submitCreate() {
    const projectName = name.trim();
    if (!projectName || pending || disabled) return;
    setPending(true);
    try {
      await onCreate(projectName);
    } finally {
      setPending(false);
      resetForm();
      setOpen(false);
    }
  }

  async function submitRemove() {
    if (!removingPath || !removingName || removeName !== removingName || pending || disabled) return;
    setPending(true);
    try {
      const failure = await onRemove(removingPath);
      if (failure === null) {
        resetForm();
        setOpen(false);
      }
    } finally {
      setPending(false);
    }
  }

  return (
    <div ref={rootRef} className="relative">
      <button
        type="button"
        disabled={disabled}
        className="flex h-7 w-full min-w-0 items-center gap-1 rounded-md border border-input bg-background px-2 text-sm hover:bg-accent disabled:opacity-50"
        onClick={() => {
          if (open) resetForm();
          setOpen((current) => !current);
        }}
      >
        <span className="truncate">{display}</span>
        <ChevronDown className={cn("ml-auto size-3 shrink-0 transition-transform", open && "rotate-180")} />
      </button>

      {open && (
        <div className="absolute left-0 right-0 top-full z-50 mt-1 max-h-72 overflow-y-auto scrollbar-hide rounded-md border bg-popover p-1 text-sm shadow-md">
          {creating ? (
            <div className="space-y-2 px-1 py-1.5">
              <p className="text-[11px] text-muted-foreground">{dict.createDescription}</p>
              <Input
                ref={createInputRef}
                aria-label={dict.namePlaceholder}
                value={name}
                onChange={(event) => setName(event.target.value)}
                placeholder={dict.namePlaceholder}
                disabled={pending}
                onKeyDown={(event) => {
                  if (event.key === "Enter") void submitCreate();
                  if (event.key === "Escape") resetForm();
                }}
                className="h-7"
              />
              <div className="flex gap-1">
                <button
                  type="button"
                  className="flex-1 rounded bg-primary px-2 py-1 text-[11px] text-primary-foreground hover:opacity-90 disabled:opacity-50"
                  disabled={pending || !name.trim()}
                  onClick={() => void submitCreate()}
                >
                  {dict.confirm}
                </button>
                <button
                  type="button"
                  className="flex-1 rounded px-2 py-1 text-[11px] hover:bg-accent disabled:opacity-50"
                  disabled={pending}
                  onClick={resetForm}
                >
                  {dict.cancel}
                </button>
              </div>
            </div>
          ) : removingPath && removingName ? (
            <div className="space-y-2 px-1 py-1.5">
              <p className="text-xs font-medium">{dict.removeTitle}</p>
              <p className="text-[11px] text-muted-foreground">{dict.removeDescription}</p>
              <p className="truncate text-[11px] font-medium" title={removingPath}>
                {removingName}
              </p>
              <p className="truncate text-[10px] text-muted-foreground" title={removingPath}>
                {removingPath}
              </p>
              <Input
                ref={removeInputRef}
                aria-label={dict.removeNameLabel}
                value={removeName}
                onChange={(event) => setRemoveName(event.target.value)}
                placeholder={dict.namePlaceholder}
                disabled={pending}
                onKeyDown={(event) => {
                  if (event.key === "Enter") void submitRemove();
                  if (event.key === "Escape") resetForm();
                }}
                className="h-7"
              />
              <div className="flex gap-1">
                <button
                  type="button"
                  className="flex-1 rounded bg-destructive px-2 py-1 text-[11px] text-destructive-foreground hover:opacity-90 disabled:opacity-50"
                  disabled={pending || disabled || removeName !== removingName}
                  onClick={() => void submitRemove()}
                >
                  {pending ? dict.removing : dict.removeConfirm}
                </button>
                <button
                  type="button"
                  className="flex-1 rounded px-2 py-1 text-[11px] hover:bg-accent disabled:opacity-50"
                  disabled={pending}
                  onClick={resetForm}
                >
                  {dict.cancel}
                </button>
              </div>
            </div>
          ) : (
            <>
              <button
                type="button"
                className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
                onClick={() => {
                  resetForm();
                  setCreating(true);
                }}
              >
                <Plus className="size-3" />
                {dict.createNew}
              </button>
              <button
                type="button"
                className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
                onClick={() => {
                  setOpen(false);
                  void onCreate("example01", "example01");
                }}
              >
                <Sparkles className="size-3" />
                {dict.createExample}
              </button>

              {projects.length > 0 && <div className="my-1 h-px bg-border" />}

              {projects.map((path) => {
                const name = projectName(path);
                const removeLabel = dict.removeAria.replace("{name}", name);
                return (
                  <div key={path} className="flex items-center rounded-sm hover:bg-accent">
                    <button
                      type="button"
                      className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
                      onClick={() => {
                        onSelect(path);
                        setOpen(false);
                      }}
                    >
                      <Check className={cn("size-3 shrink-0", value === path ? "opacity-100" : "opacity-0")} />
                      <span className="truncate text-xs">{name}</span>
                    </button>
                    <button
                      type="button"
                      aria-label={removeLabel}
                      title={removeLabel}
                      className="mr-1 shrink-0 rounded p-1 text-muted-foreground hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                      disabled={disabled}
                      onClick={() => {
                        setName("");
                        setCreating(false);
                        setRemovingPath(path);
                        setRemoveName("");
                      }}
                    >
                      <Trash2 className="size-3" />
                    </button>
                  </div>
                );
              })}

              {projects.length === 0 && <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.emptyList}</p>}
            </>
          )}
        </div>
      )}
    </div>
  );
}
