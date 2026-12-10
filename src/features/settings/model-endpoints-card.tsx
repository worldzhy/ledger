import { LoaderCircle, Pencil, Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Dialog } from "@/components/ui/dialog";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Input } from "@/components/ui/input";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ModelEndpoint, ModelSettings, TestOutcome } from "@/lib/generated";

import { Notice } from "./notice";

type EditorState = {
  endpoint: ModelEndpoint;
  credential: string;
  isNew: boolean;
  initial: string;
};

type BusyState = {
  action: "save" | "saveAndTest" | "test" | "delete";
  id: string | null;
} | null;

export function ModelEndpointsCard({ disabled }: { disabled: boolean }) {
  const dict = useDictionary().settings.modelEndpoints;
  const [settings, setSettings] = useState<ModelSettings | null>(null);
  const [hints, setHints] = useState<Record<string, string>>({});
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [deletingEndpoint, setDeletingEndpoint] = useState<ModelEndpoint | null>(null);
  const [discardConfirmation, setDiscardConfirmation] = useState(false);
  const [busy, setBusy] = useState<BusyState>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);

  const load = useCallback(async () => {
    try {
      const [saved, keyHints] = await Promise.all([api.modelSettings(), api.modelKeyHints()]);
      setSettings(saved);
      setHints(keyHints);
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const openNewEditor = () => {
    setError(null);
    setOutcome(null);
    setEditor(
      createEditor(
        {
          id: crypto.randomUUID(),
          label: "",
          baseUrl: "",
          model: "",
          credentialRef: "",
        },
        true,
      ),
    );
  };

  const requestCloseEditor = () => {
    if (!editor) return;
    if (JSON.stringify({ endpoint: editor.endpoint, credential: editor.credential }) !== editor.initial) {
      setDiscardConfirmation(true);
      return;
    }
    setEditor(null);
    setError(null);
  };

  const saveEndpoint = useCallback(
    async (andTest: boolean) => {
      if (!editor || !settings) return;
      const { endpoint, credential, isNew } = editor;
      if (!endpoint.label.trim() || !endpoint.baseUrl.trim() || !endpoint.model.trim()) {
        setError(dict.requiredLabel);
        return;
      }
      if (!endpoint.baseUrl.trim().startsWith("http://") && !endpoint.baseUrl.trim().startsWith("https://")) {
        setError(dict.baseUrlInvalid);
        return;
      }

      setBusy({ action: andTest ? "saveAndTest" : "save", id: endpoint.id });
      setError(null);
      setOutcome(null);
      try {
        const saved = await api.saveModelSettings({
          ...settings,
          endpoints: isNew
            ? [...settings.endpoints, endpoint]
            : settings.endpoints.map((item) => (item.id === endpoint.id ? endpoint : item)),
        });
        const savedEndpoint = saved.endpoints.find((item) => item.id === endpoint.id)!;
        if (credential.trim()) {
          await api.saveModelCredential(savedEndpoint.id, credential);
        }
        setSettings(saved);
        setHints(await api.modelKeyHints());
        setEditor(null);
        setDiscardConfirmation(false);
        setOutcome({ ok: true, detail: dict.saveOutcome });
        if (andTest) {
          setBusy({ action: "test", id: savedEndpoint.id });
          setOutcome(await api.testModel(savedEndpoint.id));
        }
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [dict, editor, settings],
  );

  const testEndpoint = useCallback(async (id: string) => {
    setBusy({ action: "test", id });
    setError(null);
    setOutcome(null);
    try {
      setOutcome(await api.testModel(id));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const removeEndpoint = useCallback(async () => {
    if (!settings || !deletingEndpoint) return;
    setBusy({ action: "delete", id: deletingEndpoint.id });
    setError(null);
    setOutcome(null);
    try {
      const saved = await api.saveModelSettings({
        ...settings,
        endpoints: settings.endpoints.filter((endpoint) => endpoint.id !== deletingEndpoint.id),
      });
      setSettings(saved);
      setDeletingEndpoint(null);
      setOutcome({ ok: true, detail: dict.deleteOutcome });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [deletingEndpoint, dict.deleteOutcome, settings]);

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={editor || deletingEndpoint ? null : error} outcome={outcome} />
      <div className="flex items-start justify-between gap-4">
        <p className="max-w-2xl text-xs leading-5 text-muted-foreground">{dict.helper}</p>
        <Button type="button" size="sm" className="shrink-0" disabled={locked || !settings} onClick={openNewEditor}>
          <Plus />
          {dict.addEndpoint}
        </Button>
      </div>

      {settings?.endpoints.length === 0 && (
        <div className="rounded-lg border border-dashed px-4 py-8 text-center">
          <p className="text-sm font-medium">{dict.empty}</p>
        </div>
      )}

      <div className="space-y-3">
        {settings?.endpoints.map((endpoint) => {
          const hint = hints[endpoint.id];
          const testing = busy?.action === "test" && busy.id === endpoint.id;
          return (
            <article key={endpoint.id} className="rounded-lg border bg-background p-4">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-medium">{endpoint.label}</h3>
                {settings.endpointId === endpoint.id && <Badge variant="secondary">{dict.defaultBadge}</Badge>}
                {hint && (
                  <Badge variant="outline" className="font-mono text-xs">
                    {dict.keySavedHint} {hint}
                  </Badge>
                )}
              </div>
              <dl className="mt-3 grid gap-3 text-xs sm:grid-cols-2">
                <div className="min-w-0">
                  <dt className="text-muted-foreground">{dict.baseUrlLabel}</dt>
                  <dd className="mt-1 truncate font-mono" title={endpoint.baseUrl}>
                    {endpoint.baseUrl}
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-muted-foreground">{dict.modelLabel}</dt>
                  <dd className="mt-1 truncate font-mono" title={endpoint.model}>
                    {endpoint.model}
                  </dd>
                </div>
              </dl>
              <div className="mt-3 flex flex-wrap justify-end gap-2 border-t pt-3">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={locked}
                  onClick={() => void testEndpoint(endpoint.id)}
                >
                  {testing && <LoaderCircle className="animate-spin" />}
                  {testing ? dict.testing : dict.test}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  disabled={locked}
                  onClick={() => {
                    setError(null);
                    setOutcome(null);
                    setEditor(createEditor(endpoint, false));
                  }}
                >
                  <Pencil />
                  {dict.edit}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  className="text-destructive hover:text-destructive"
                  disabled={locked}
                  onClick={() => {
                    setError(null);
                    setOutcome(null);
                    setDeletingEndpoint(endpoint);
                  }}
                >
                  <Trash2 />
                  {dict.delete}
                </Button>
              </div>
            </article>
          );
        })}
      </div>

      {editor && (
        <Dialog
          title={editor.isNew ? dict.addTitle : dict.editTitle}
          description={dict.editorDescription}
          closeLabel={dict.close}
          busy={busy !== null}
          onClose={requestCloseEditor}
          footer={
            <>
              <Button type="button" variant="ghost" disabled={locked} onClick={requestCloseEditor}>
                {dict.cancel}
              </Button>
              <Button type="button" variant="outline" disabled={locked} onClick={() => void saveEndpoint(true)}>
                {busy?.action === "saveAndTest" && <LoaderCircle className="animate-spin" />}
                {busy?.action === "saveAndTest" ? dict.saving : dict.saveAndTest}
              </Button>
              <Button type="submit" form="model-connection-form" disabled={locked}>
                {busy?.action === "save" && <LoaderCircle className="animate-spin" />}
                {busy?.action === "save" ? dict.saving : dict.save}
              </Button>
            </>
          }
        >
          <form
            id="model-connection-form"
            className="space-y-4"
            noValidate
            onSubmit={(event) => {
              event.preventDefault();
              void saveEndpoint(false);
            }}
          >
            {error && <ErrorNotice message={error} />}
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.nameLabel}</span>
              <Input
                autoFocus
                value={editor.endpoint.label}
                placeholder={dict.labelPlaceholder}
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) =>
                    current ? { ...current, endpoint: { ...current.endpoint, label: event.target.value } } : current,
                  )
                }
              />
            </label>
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.baseUrlLabel}</span>
              <Input
                value={editor.endpoint.baseUrl}
                placeholder="https://api.openai.com/v1"
                spellCheck={false}
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) =>
                    current ? { ...current, endpoint: { ...current.endpoint, baseUrl: event.target.value } } : current,
                  )
                }
              />
            </label>
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.modelLabel}</span>
              <Input
                value={editor.endpoint.model}
                placeholder={dict.modelPlaceholder}
                spellCheck={false}
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) =>
                    current ? { ...current, endpoint: { ...current.endpoint, model: event.target.value } } : current,
                  )
                }
              />
            </label>
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.keyLabel}</span>
              <Input
                type="password"
                value={editor.credential}
                placeholder={dict.keyPlaceholder}
                autoComplete="off"
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) => (current ? { ...current, credential: event.target.value } : current))
                }
              />
              {!editor.isNew && hints[editor.endpoint.id] && (
                <span className="block text-xs text-muted-foreground">
                  {dict.keySavedHint} {hints[editor.endpoint.id]}
                </span>
              )}
            </label>
          </form>
        </Dialog>
      )}

      {deletingEndpoint && (
        <ConfirmDialog
          title={dict.deleteTitle}
          description={
            <>
              <p>{dict.deleteDescription}</p>
              <p className="font-medium text-foreground">{deletingEndpoint.label}</p>
              {settings?.endpointId === deletingEndpoint.id && settings.endpoints.length > 1 && (
                <p>{dict.deleteDefaultDescription}</p>
              )}
            </>
          }
          confirmLabel={dict.delete}
          confirmingLabel={dict.deleting}
          cancelLabel={dict.cancel}
          closeLabel={dict.close}
          busy={busy?.action === "delete"}
          onClose={() => setDeletingEndpoint(null)}
          onConfirm={() => void removeEndpoint()}
        >
          {error && <ErrorNotice message={error} />}
        </ConfirmDialog>
      )}

      {discardConfirmation && (
        <ConfirmDialog
          title={dict.discardTitle}
          description={dict.discardDescription}
          confirmLabel={dict.discardConfirm}
          confirmingLabel={dict.discardConfirm}
          cancelLabel={dict.cancel}
          closeLabel={dict.close}
          onClose={() => setDiscardConfirmation(false)}
          onConfirm={() => {
            setDiscardConfirmation(false);
            setEditor(null);
            setError(null);
          }}
        />
      )}
    </div>
  );
}

function createEditor(endpoint: ModelEndpoint, isNew: boolean): EditorState {
  const draft = { endpoint: { ...endpoint }, credential: "" };
  return { ...draft, isNew, initial: JSON.stringify(draft) };
}
