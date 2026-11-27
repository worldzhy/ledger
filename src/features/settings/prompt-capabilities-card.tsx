import { Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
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
  const scopeLabel = source === "project" ? dict.scopeProject : dict.scopeGlobal;
  const kindLabelFor = (value: PromptCapabilityKind) => (value === "command" ? dict.kindCommand : dict.kindSkill);
  const labelFor = (value: PromptCapabilityKind) => `${scopeLabel}${kindLabelFor(value)}`;
  const items = catalog ? (kind === "command" ? catalog.commands : catalog.skills) : [];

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
      setNotice(`${labelFor(draft.kind)}${dict.saveOutcome}`);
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
      setNotice(`${labelFor(draft.kind)}${dict.deleteOutcome}`);
      setDraft(null);
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={notice ? { ok: true, detail: notice } : null} />
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-1">
          {(["command", "skill"] as const).map((value) => (
            <Button
              key={value}
              size="sm"
              variant={kind === value ? "secondary" : "ghost"}
              disabled={locked}
              onClick={() => selectKind(value)}
            >
              {labelFor(value)}
            </Button>
          ))}
        </div>
        <Button size="sm" variant="outline" disabled={locked} onClick={create}>
          <Plus />
          {dict.newDraft}
          {labelFor(kind)}
        </Button>
      </div>

      {loading ? (
        <p className="py-4 text-sm text-muted-foreground">{dict.loading}</p>
      ) : items.length === 0 ? (
        <p className="border-y py-4 text-sm text-muted-foreground">
          {dict.emptyItems}
          {labelFor(kind)}。
        </p>
      ) : (
        <div className="divide-y border-y">
          {items.map((item) => (
            <button
              key={item.id}
              type="button"
              className="flex w-full items-center gap-3 px-1 py-3 text-left hover:bg-muted/40 disabled:opacity-50"
              disabled={locked}
              onClick={() => edit(item)}
            >
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm font-medium">{item.name}</span>
                <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                  {item.description || dict.noDescription}
                </span>
              </span>
              <code className="shrink-0 text-xs text-muted-foreground">/{capabilitySlug(item)}</code>
            </button>
          ))}
        </div>
      )}

      {draft && (
        <div className="space-y-4 border-t pt-5">
          <h3 className="text-sm font-medium">
            {draft.originalSlug ? dict.editTitle : dict.newTitle}
            {labelFor(draft.kind)}
          </h3>
          <div className="grid gap-3 md:grid-cols-2">
            <label className="space-y-1 text-xs text-muted-foreground">
              {dict.nameLabel}
              <Input
                value={draft.name}
                placeholder={draft.kind === "command" ? dict.namePlaceholderCommand : dict.namePlaceholderSkill}
                disabled={locked}
                onChange={(event) => setDraft({ ...draft, name: event.target.value })}
              />
            </label>
            <label className="space-y-1 text-xs text-muted-foreground">
              {dict.slugLabel}
              <Input
                value={draft.slug}
                placeholder="weekly-report"
                disabled={locked}
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                onChange={(event) => setDraft({ ...draft, slug: event.target.value })}
              />
            </label>
          </div>
          <p className="-mt-2 text-[11px] text-muted-foreground">{dict.slugHint}</p>
          <label className="block space-y-1 text-xs text-muted-foreground">
            {dict.descriptionLabel}
            <Input
              value={draft.description}
              placeholder={dict.descriptionPlaceholder}
              disabled={locked}
              onChange={(event) => setDraft({ ...draft, description: event.target.value })}
            />
          </label>
          <label className="block space-y-1 text-xs text-muted-foreground">
            {dict.contentLabel}
            <Textarea
              className="min-h-48"
              value={draft.content}
              placeholder={draft.kind === "command" ? dict.contentPlaceholderCommand : dict.contentPlaceholderSkill}
              disabled={locked}
              spellCheck={false}
              onChange={(event) => setDraft({ ...draft, content: event.target.value })}
            />
          </label>
          <div className="flex items-center justify-between gap-2">
            <div>
              {draft.originalSlug && (
                <Button
                  size="sm"
                  variant="ghost"
                  className="text-destructive"
                  disabled={locked}
                  onClick={() => void remove()}
                >
                  {busy === "delete" ? dict.deleting : dict.delete}
                </Button>
              )}
            </div>
            <div className="flex items-center gap-2">
              <Button size="sm" variant="ghost" disabled={locked} onClick={() => setDraft(null)}>
                {dict.cancel}
              </Button>
              <Button
                size="sm"
                disabled={locked || !draft.name.trim() || !draft.slug.trim() || !draft.content.trim()}
                onClick={() => void save()}
              >
                {busy === "save" ? dict.saving : dict.save}
              </Button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function capabilitySlug(item: PromptCapability): string {
  return item.id.slice(item.id.indexOf(":") + 1);
}
