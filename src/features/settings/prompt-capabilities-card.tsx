import { ChevronRight, Command as CommandIcon, LoaderCircle, Plus, Sparkles, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
import type { AppCopy } from "@/i18n/types";
import { api, errorMessage } from "@/lib/api";
import type {
  PromptCapabilities,
  PromptCapability,
  PromptCapabilityKind,
  PromptCapabilitySource,
} from "@/lib/generated";

import { Notice } from "./notice";

type Draft = {
  kind: PromptCapabilityKind;
  originalSlug: string | null;
  slug: string;
  name: string;
  description: string;
  content: string;
};

type CapabilityDictionary = AppCopy["settings"]["capabilities"];

export function PromptCapabilitiesCard({
  source,
  capabilitiesRevision,
  disabled,
}: {
  source: PromptCapabilitySource;
  capabilitiesRevision: number;
  disabled: boolean;
}) {
  const dict = useDictionary().settings.capabilities;
  const [catalog, setCatalog] = useState<PromptCapabilities | null>(null);
  const [kind, setKind] = useState<PromptCapabilityKind>("command");
  const [draft, setDraft] = useState<Draft | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<"save" | "delete" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const sourceRef = useRef(source);

  useEffect(() => {
    let active = true;
    const sourceChanged = sourceRef.current !== source;
    sourceRef.current = source;
    if (sourceChanged) {
      setCatalog(null);
      setDraft(null);
    }
    setLoading(true);
    setError(null);
    setNotice(null);
    api
      .promptCapabilities(source)
      .then((loaded) => {
        if (active) setCatalog(loaded);
      })
      .catch((caught) => {
        if (active) setError(errorMessage(caught));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [source, capabilitiesRevision]);

  const locked = disabled || loading || busy !== null;
  const items = catalog ? (kind === "command" ? catalog.commands : catalog.skills) : [];
  const copy = copyFor(kind, dict);
  const draftCopy = draft ? copyFor(draft.kind, dict) : null;
  const KindIcon = kind === "command" ? CommandIcon : Sparkles;
  const DraftIcon = draft?.kind === "skill" ? Sparkles : CommandIcon;
  const scopeLabel = source === "project" ? dict.scopeProject : dict.scopeGlobal;

  const selectKind = (next: PromptCapabilityKind) => {
    setKind(next);
    setDraft(null);
    setError(null);
    setNotice(null);
  };

  const create = () => {
    setDraft({ kind, originalSlug: null, slug: "", name: "", description: "", content: "" });
    setError(null);
    setNotice(null);
  };

  const edit = (item: PromptCapability) => {
    setDraft({
      kind,
      originalSlug: capabilitySlug(item),
      slug: capabilitySlug(item),
      name: item.name,
      description: item.description,
      content: item.content,
    });
    setError(null);
    setNotice(null);
  };

  const save = async () => {
    if (!draft) return;
    setBusy("save");
    setError(null);
    setNotice(null);
    try {
      const saved = await api.savePromptCapability({
        kind: draft.kind,
        source,
        slug: draft.slug,
        name: draft.name,
        description: draft.description,
        content: draft.content,
        previousSlug: draft.originalSlug,
      });
      setCatalog(saved);
      setDraft({ ...draft, originalSlug: draft.slug });
      setNotice(copyFor(draft.kind, dict).saveOutcome);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  };

  const remove = async () => {
    if (!draft?.originalSlug) return;
    setBusy("delete");
    setError(null);
    setNotice(null);
    try {
      setCatalog(await api.deletePromptCapability(draft.kind, source, draft.originalSlug));
      setNotice(copyFor(draft.kind, dict).deleteOutcome);
      setDraft(null);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="space-y-5 pt-2">
      <Notice error={error} outcome={notice ? { ok: true, detail: notice } : null} />

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="inline-flex items-center gap-1 rounded-lg bg-muted/70 p-1">
          {(["command", "skill"] as const).map((value) => {
            const tabCopy = copyFor(value, dict);
            const TabIcon = value === "command" ? CommandIcon : Sparkles;
            const count = catalog ? (value === "command" ? catalog.commands.length : catalog.skills.length) : null;
            const active = kind === value;
            return (
              <button
                key={value}
                type="button"
                aria-pressed={active}
                className={`inline-flex h-8 items-center gap-2 rounded-md px-3 text-xs font-medium transition-all focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 ${
                  active ? "bg-background text-foreground shadow-sm" : "text-muted-foreground hover:text-foreground"
                }`}
                disabled={locked}
                onClick={() => selectKind(value)}
              >
                <TabIcon className="size-3.5" />
                {tabCopy.label}
                <span
                  className={`min-w-5 rounded-full px-1.5 py-0.5 text-center text-[10px] leading-3 tabular-nums ${
                    active ? "bg-muted text-foreground" : "bg-background/60 text-muted-foreground"
                  }`}
                >
                  {count ?? "–"}
                </span>
              </button>
            );
          })}
        </div>

        {draft ? (
          <span className="rounded-full border bg-background px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
            {scopeLabel}
          </span>
        ) : (
          <Button type="button" size="sm" disabled={locked} onClick={create}>
            <Plus />
            {copy.newLabel}
          </Button>
        )}
      </div>

      {draft && draftCopy ? (
        <section
          aria-labelledby="capability-editor-title"
          className="overflow-hidden rounded-xl border bg-background shadow-sm"
        >
          <header className="flex items-center gap-3 border-b bg-muted/20 px-5 py-4">
            <div className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-brand/10 text-brand dark:bg-emerald-400/10 dark:text-emerald-300">
              <DraftIcon className="size-4" />
            </div>
            <div className="min-w-0">
              <h2 id="capability-editor-title" className="text-sm font-semibold tracking-tight">
                {draft.originalSlug ? draftCopy.editTitle : draftCopy.newLabel}
              </h2>
              <p className="mt-0.5 text-xs leading-5 text-muted-foreground">{draftCopy.editorDescription}</p>
            </div>
          </header>

          <div className="space-y-5 p-5">
            <div className="grid gap-4 md:grid-cols-2">
              <label className="block space-y-2 text-xs font-medium">
                {dict.nameLabel}
                <Input
                  className="h-10"
                  value={draft.name}
                  placeholder={draftCopy.namePlaceholder}
                  disabled={locked}
                  onChange={(event) => setDraft({ ...draft, name: event.target.value })}
                />
              </label>
              <label htmlFor="capability-slug" className="block space-y-2 text-xs font-medium">
                {dict.slugLabel}
                <span className="relative block">
                  <span
                    aria-hidden="true"
                    className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 font-mono text-sm text-muted-foreground"
                  >
                    /
                  </span>
                  <Input
                    id="capability-slug"
                    className="h-10 pl-7 font-mono"
                    value={draft.slug}
                    placeholder="weekly-report"
                    disabled={locked}
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    onChange={(event) => setDraft({ ...draft, slug: event.target.value })}
                  />
                </span>
              </label>
            </div>
            <p className="-mt-3 text-[11px] leading-4 text-muted-foreground">{dict.slugHint}</p>

            <label className="block space-y-2 text-xs font-medium">
              {dict.descriptionLabel}
              <Input
                className="h-10"
                value={draft.description}
                placeholder={dict.descriptionPlaceholder}
                disabled={locked}
                onChange={(event) => setDraft({ ...draft, description: event.target.value })}
              />
            </label>

            <label className="block space-y-2 text-xs font-medium">
              <span className="flex items-center justify-between gap-3">
                {draftCopy.contentLabel}
                <span className="rounded border bg-muted/50 px-1.5 py-0.5 font-mono text-[10px] font-normal text-muted-foreground">
                  Markdown
                </span>
              </span>
              <Textarea
                className="min-h-44 resize-y leading-6"
                value={draft.content}
                placeholder={draftCopy.contentPlaceholder}
                disabled={locked}
                spellCheck={false}
                onChange={(event) => setDraft({ ...draft, content: event.target.value })}
              />
            </label>
          </div>

          <footer className="flex items-center justify-between gap-3 border-t bg-muted/20 px-5 py-3">
            <div>
              {draft.originalSlug && (
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  className="text-destructive hover:bg-destructive/10 hover:text-destructive"
                  disabled={locked}
                  onClick={() => void remove()}
                >
                  <Trash2 />
                  {busy === "delete" ? dict.deleting : dict.delete}
                </Button>
              )}
            </div>
            <div className="flex items-center gap-2">
              <Button type="button" size="sm" variant="ghost" disabled={locked} onClick={() => setDraft(null)}>
                {dict.cancel}
              </Button>
              <Button
                type="button"
                size="sm"
                className="min-w-20"
                disabled={locked || !draft.name.trim() || !draft.slug.trim() || !draft.content.trim()}
                onClick={() => void save()}
              >
                {busy === "save" && <LoaderCircle className="animate-spin" />}
                {busy === "save" ? dict.saving : dict.save}
              </Button>
            </div>
          </footer>
        </section>
      ) : loading ? (
        <div
          role="status"
          className="flex min-h-52 flex-col items-center justify-center gap-3 rounded-xl border bg-background text-sm text-muted-foreground"
        >
          <LoaderCircle className="size-5 animate-spin" />
          {dict.loading}
        </div>
      ) : items.length === 0 ? (
        <div className="flex min-h-64 flex-col items-center justify-center rounded-xl border border-dashed bg-muted/10 px-6 py-10 text-center">
          <div className="flex size-11 items-center justify-center rounded-xl border bg-background text-muted-foreground shadow-sm">
            <KindIcon className="size-5" />
          </div>
          <h2 className="mt-4 text-sm font-semibold tracking-tight">{copy.emptyTitle}</h2>
          <p className="mt-1.5 max-w-sm text-xs leading-5 text-muted-foreground">{copy.emptyDescription}</p>
          <Button type="button" size="sm" variant="outline" className="mt-5" disabled={locked} onClick={create}>
            <Plus />
            {copy.newLabel}
          </Button>
        </div>
      ) : (
        <div className="overflow-hidden rounded-xl border bg-background">
          <div className="divide-y">
            {items.map((item) => (
              <button
                key={item.id}
                type="button"
                className="group flex w-full items-center gap-3 px-4 py-3.5 text-left transition-colors hover:bg-muted/30 focus-visible:relative focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-50"
                disabled={locked}
                onClick={() => edit(item)}
              >
                <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground transition-colors group-hover:bg-brand/10 group-hover:text-brand dark:group-hover:bg-emerald-400/10 dark:group-hover:text-emerald-300">
                  <KindIcon className="size-4" />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-2">
                    <span className="truncate text-sm font-medium">{item.name}</span>
                    <code className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground">
                      /{capabilitySlug(item)}
                    </code>
                  </span>
                  <span className="mt-1 block truncate text-xs text-muted-foreground">
                    {item.description || dict.noDescription}
                  </span>
                </span>
                <ChevronRight className="size-4 shrink-0 text-muted-foreground/50 transition-transform group-hover:translate-x-0.5 group-hover:text-muted-foreground" />
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

function copyFor(kind: PromptCapabilityKind, dict: CapabilityDictionary) {
  if (kind === "command") {
    return {
      label: dict.kindCommand,
      newLabel: dict.newCommand,
      emptyTitle: dict.emptyTitleCommand,
      emptyDescription: dict.emptyDescriptionCommand,
      editTitle: dict.editCommandTitle,
      editorDescription: dict.editorCommandDescription,
      namePlaceholder: dict.namePlaceholderCommand,
      contentLabel: dict.contentLabelCommand,
      contentPlaceholder: dict.contentPlaceholderCommand,
      saveOutcome: dict.saveOutcomeCommand,
      deleteOutcome: dict.deleteOutcomeCommand,
    };
  }
  return {
    label: dict.kindSkill,
    newLabel: dict.newSkill,
    emptyTitle: dict.emptyTitleSkill,
    emptyDescription: dict.emptyDescriptionSkill,
    editTitle: dict.editSkillTitle,
    editorDescription: dict.editorSkillDescription,
    namePlaceholder: dict.namePlaceholderSkill,
    contentLabel: dict.contentLabelSkill,
    contentPlaceholder: dict.contentPlaceholderSkill,
    saveOutcome: dict.saveOutcomeSkill,
    deleteOutcome: dict.deleteOutcomeSkill,
  };
}

function capabilitySlug(item: PromptCapability): string {
  return item.id.slice(item.id.indexOf(":") + 1);
}
