import { useEffect, useRef, useState } from "react";
import { open as pickDirectory } from "@tauri-apps/plugin-dialog";
import { Check, ChevronDown, FolderOpen, Plus, Sparkles } from "lucide-react";

import { Input } from "@/components/ui/input";
import { useDictionary } from "@/i18n/locale";
import { cn } from "@/lib/utils";

type Props = {
  projects: string[];
  value: string | null;
  disabled?: boolean;
  onCreate: (path: string, example?: string) => void | Promise<void>;
  onSelect: (path: string) => void;
};

export function ProjectSelector({ projects, value, disabled, onCreate, onSelect }: Props) {
  const dict = useDictionary().conversation.projectSelector;
  const [open, setOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [parent, setParent] = useState("~");
  const [pending, setPending] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (creating) {
      inputRef.current?.focus();
    }
  }, [creating]);

  useEffect(() => {
    if (!open) return;
    const handler = (event: MouseEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) {
        setOpen(false);
        setCreating(false);
      }
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [open]);

  const display = value ? projectName(value) : dict.noneSelected;

  async function chooseParent() {
    const selected = await pickDirectory({
      directory: true,
      multiple: false,
      title: dict.chooseTitle,
    });
    if (typeof selected === "string") {
      setParent(selected);
    }
  }

  async function submitCreate() {
    const trimmed = name.trim();
    if (!trimmed) return;
    const targetDir =
      trimmed.startsWith("/") || trimmed.startsWith("~") ? trimmed : `${parent.replace(/[\\/]+$/, "")}/${trimmed}`;
    setPending(true);
    try {
      await onCreate(targetDir);
    } finally {
      setPending(false);
      setCreating(false);
      setName("");
      setParent("~");
      setOpen(false);
    }
  }

  return (
    <div ref={rootRef} className="relative">
      <button
        type="button"
        disabled={disabled}
        className="flex h-7 w-full min-w-0 items-center gap-1 rounded-md border border-input bg-background px-2 text-sm hover:bg-accent disabled:opacity-50"
        onClick={() => setOpen((current) => !current)}
      >
        <span className="truncate">{display}</span>
        <ChevronDown className={cn("ml-auto size-3 shrink-0 transition-transform", open && "rotate-180")} />
      </button>

      {open && (
        <div className="absolute left-0 right-0 top-full z-50 mt-1 max-h-72 overflow-y-auto scrollbar-hide rounded-md border bg-popover p-1 text-sm shadow-md">
          {/* 新建项目 */}
          {creating ? (
            <div className="px-1 py-1.5">
              <Input
                ref={inputRef}
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={dict.namePlaceholder}
                disabled={pending}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void submitCreate();
                  if (e.key === "Escape") {
                    setCreating(false);
                    setName("");
                  }
                }}
                className="h-7"
              />
              <div className="mt-1 flex items-center gap-1 rounded border border-input bg-background px-2 py-1">
                <FolderOpen className="size-3 shrink-0 text-muted-foreground" />
                <span className="truncate text-[11px] text-muted-foreground" title={parent}>
                  {displayParent(parent)}
                </span>
                <button
                  type="button"
                  className="ml-auto shrink-0 text-[11px] text-primary hover:underline disabled:opacity-50"
                  disabled={pending}
                  onClick={() => void chooseParent()}
                >
                  {dict.change}
                </button>
              </div>
              <div className="mt-1 flex gap-1">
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
                  className="flex-1 rounded px-2 py-1 text-[11px] hover:bg-accent"
                  disabled={pending}
                  onClick={() => {
                    setCreating(false);
                    setName("");
                  }}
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
                  setParent("~");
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
                  const target = "~/example01";
                  setOpen(false);
                  void onCreate(target, "example01");
                }}
              >
                <Sparkles className="size-3" />
                {dict.createExample}
              </button>
            </>
          )}

          {/* 分隔线 */}
          {!creating && projects.length > 0 && <div className="my-1 h-px bg-border" />}

          {/* 项目列表 */}
          {!creating &&
            projects.map((path) => (
              <button
                key={path}
                type="button"
                className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left hover:bg-accent"
                onClick={() => {
                  onSelect(path);
                  setOpen(false);
                }}
              >
                <Check className={cn("size-3 shrink-0", value === path ? "opacity-100" : "opacity-0")} />
                <span className="truncate text-xs">{projectName(path)}</span>
              </button>
            ))}

          {!creating && projects.length === 0 && (
            <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.emptyList}</p>
          )}
        </div>
      )}
    </div>
  );
}

function projectName(path: string) {
  const trimmed = path.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

/// Shortens the current user's home prefix to `~` for display.
function displayParent(path: string) {
  return path.replace(/^\/(?:Users|home)\/[^/]+/, "~");
}
