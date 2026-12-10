import { LoaderCircle, Pencil, Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Dialog } from "@/components/ui/dialog";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { Connection, ConnectionKind, TestOutcome } from "@/lib/generated";
import { connectionKindLabel } from "@/lib/labels";

import { Notice } from "./notice";

const ENDPOINT_PLACEHOLDERS: Record<ConnectionKind, string> = {
  sqlite: "",
  postgres: "",
  s3: "s3://bucket/prefix",
  http: "https://api.example.com/v1/orders",
  snowflake: "https://<org>-<account>.snowflakecomputing.com",
  mcp: "",
};

type EditorState = {
  connection: Connection;
  credential: string;
  isNew: boolean;
  originalKind: ConnectionKind;
  initial: string;
};

type BusyState = {
  action: "save" | "saveAndTest" | "test" | "delete";
  id: string | null;
} | null;

export function ConnectionsCard({ disabled }: { disabled: boolean }) {
  const dict = useDictionary().settings.connections;
  const [connections, setConnections] = useState<Connection[]>([]);
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [deletingConnection, setDeletingConnection] = useState<Connection | null>(null);
  const [discardConfirmation, setDiscardConfirmation] = useState(false);
  const [busy, setBusy] = useState<BusyState>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);

  const load = useCallback(async () => {
    try {
      setConnections(await api.connections());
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
          connectionId: "",
          label: "",
          kind: "sqlite",
          endpoint: "",
          credentialRef: "",
          transport: { kind: "direct" },
        },
        true,
      ),
    );
  };

  const requestCloseEditor = () => {
    if (!editor) return;
    if (JSON.stringify({ connection: editor.connection, credential: editor.credential }) !== editor.initial) {
      setDiscardConfirmation(true);
      return;
    }
    setEditor(null);
    setError(null);
  };

  const saveConnection = useCallback(
    async (andTest: boolean) => {
      if (!editor) return;
      const { connection, credential, isNew, originalKind } = editor;
      if (!connection.label.trim()) {
        setError(dict.requiredLabel);
        return;
      }
      if (needsEndpoint(connection.kind) && !connection.endpoint.trim()) {
        setError(dict.endpointRequired);
        return;
      }
      if (connection.transport.kind === "mcp" && !connection.transport.url.trim()) {
        setError(dict.mcpUrlRequired);
        return;
      }
      if (((isNew && connection.kind !== "http") || connection.kind !== originalKind) && !credential.trim()) {
        setError(dict.credentialRequired);
        return;
      }

      setBusy({ action: andTest ? "saveAndTest" : "save", id: connection.connectionId || null });
      setError(null);
      setOutcome(null);
      try {
        const saved = await api.saveConnection(connection, credential.trim() ? credential : undefined);
        const savedConnection = isNew
          ? saved.find((item) => connections.every((existing) => existing.connectionId !== item.connectionId))
          : saved.find((item) => item.connectionId === connection.connectionId);
        setConnections(saved);
        setEditor(null);
        setDiscardConfirmation(false);
        setOutcome({ ok: true, detail: dict.saveOutcome });
        if (andTest && savedConnection) {
          setBusy({ action: "test", id: savedConnection.connectionId });
          setOutcome(await api.testConnection(savedConnection.connectionId));
        }
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [connections, dict, editor],
  );

  const testConnection = useCallback(async (id: string) => {
    setBusy({ action: "test", id });
    setError(null);
    setOutcome(null);
    try {
      setOutcome(await api.testConnection(id));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const removeConnection = useCallback(async () => {
    if (!deletingConnection) return;
    setBusy({ action: "delete", id: deletingConnection.connectionId });
    setError(null);
    setOutcome(null);
    try {
      setConnections(await api.deleteConnection(deletingConnection.connectionId));
      setDeletingConnection(null);
      setOutcome({ ok: true, detail: dict.deleteOutcome });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [deletingConnection, dict.deleteOutcome]);

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={editor || deletingConnection ? null : error} outcome={outcome} />
      <div className="flex items-start justify-between gap-4">
        <p className="max-w-2xl text-xs leading-5 text-muted-foreground">{dict.helper}</p>
        <Button type="button" size="sm" className="shrink-0" disabled={locked} onClick={openNewEditor}>
          <Plus />
          {dict.addConnection}
        </Button>
      </div>

      {connections.length === 0 && (
        <div className="rounded-lg border border-dashed px-4 py-8 text-center">
          <p className="text-sm font-medium">{dict.empty}</p>
        </div>
      )}

      <div className="space-y-3">
        {connections.map((connection) => {
          const testing = busy?.action === "test" && busy.id === connection.connectionId;
          const endpoint = connection.transport.kind === "mcp" ? connection.transport.url : connection.endpoint;
          return (
            <article key={connection.connectionId} className="rounded-lg border bg-background p-4">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-medium">{connection.label}</h3>
                <Badge variant="secondary">{connectionKindLabel(connection.kind)}</Badge>
                <Badge variant="outline">
                  {connection.transport.kind === "direct" ? dict.transportDirect : dict.transportMcp}
                </Badge>
              </div>
              <p className="mt-2 text-xs leading-5 text-muted-foreground">
                {connection.transport.kind === "direct" ? dict.transportDirectHint : dict.transportMcpHint}
              </p>
              {endpoint && (
                <dl className="mt-3 text-xs">
                  <dt className="text-muted-foreground">{dict.endpointLabel}</dt>
                  <dd className="mt-1 truncate font-mono" title={endpoint}>
                    {endpoint}
                  </dd>
                </dl>
              )}
              <div className="mt-3 flex flex-wrap justify-end gap-2 border-t pt-3">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={locked}
                  onClick={() => void testConnection(connection.connectionId)}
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
                    setEditor(createEditor(connection, false));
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
                    setDeletingConnection(connection);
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
              <Button type="button" variant="outline" disabled={locked} onClick={() => void saveConnection(true)}>
                {busy?.action === "saveAndTest" && <LoaderCircle className="animate-spin" />}
                {busy?.action === "saveAndTest" ? dict.saving : dict.saveAndTest}
              </Button>
              <Button type="submit" form="database-connection-form" disabled={locked}>
                {busy?.action === "save" && <LoaderCircle className="animate-spin" />}
                {busy?.action === "save" ? dict.saving : dict.save}
              </Button>
            </>
          }
        >
          <form
            id="database-connection-form"
            className="space-y-4"
            noValidate
            onSubmit={(event) => {
              event.preventDefault();
              void saveConnection(false);
            }}
          >
            {error && <ErrorNotice message={error} />}
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.typeLabel}</span>
              <select
                className="h-9 w-full rounded-md border border-input bg-background px-3 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-50"
                value={editor.connection.kind}
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) =>
                    current
                      ? {
                          ...current,
                          credential: "",
                          connection: {
                            ...current.connection,
                            kind: event.target.value as ConnectionKind,
                            endpoint: "",
                          },
                        }
                      : current,
                  )
                }
              >
                <option value="sqlite">SQLite</option>
                <option value="postgres">PostgreSQL</option>
                <option value="s3">S3</option>
                <option value="http">HTTP</option>
                <option value="snowflake">Snowflake</option>
              </select>
            </label>
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.nameLabel}</span>
              <Input
                value={editor.connection.label}
                placeholder={dict.labelPlaceholder}
                disabled={locked}
                onChange={(event) =>
                  setEditor((current) =>
                    current
                      ? { ...current, connection: { ...current.connection, label: event.target.value } }
                      : current,
                  )
                }
              />
            </label>
            {needsEndpoint(editor.connection.kind) && (
              <label className="block space-y-1.5 text-sm">
                <span className="font-medium">{dict.endpointLabel}</span>
                <Input
                  value={editor.connection.endpoint}
                  placeholder={ENDPOINT_PLACEHOLDERS[editor.connection.kind]}
                  spellCheck={false}
                  disabled={locked}
                  onChange={(event) =>
                    setEditor((current) =>
                      current
                        ? { ...current, connection: { ...current.connection, endpoint: event.target.value } }
                        : current,
                    )
                  }
                />
              </label>
            )}
            <fieldset className="space-y-2">
              <legend className="text-sm font-medium">{dict.transportLabel}</legend>
              <div className="grid gap-2 sm:grid-cols-2">
                <label className="flex cursor-pointer items-start gap-2 rounded-md border p-3 text-sm has-checked:border-ring has-checked:bg-accent/40">
                  <input
                    type="radio"
                    name="connection-transport"
                    className="mt-1"
                    disabled={locked}
                    checked={editor.connection.transport.kind === "direct"}
                    onChange={() =>
                      setEditor((current) =>
                        current
                          ? { ...current, connection: { ...current.connection, transport: { kind: "direct" } } }
                          : current,
                      )
                    }
                  />
                  <span>
                    <span className="block font-medium">{dict.transportDirect}</span>
                    <span className="mt-1 block text-xs leading-5 text-muted-foreground">
                      {dict.transportDirectHint}
                    </span>
                  </span>
                </label>
                <label className="flex cursor-pointer items-start gap-2 rounded-md border p-3 text-sm has-checked:border-ring has-checked:bg-accent/40">
                  <input
                    type="radio"
                    name="connection-transport"
                    className="mt-1"
                    disabled={locked}
                    checked={editor.connection.transport.kind === "mcp"}
                    onChange={() =>
                      setEditor((current) =>
                        current
                          ? {
                              ...current,
                              connection: {
                                ...current.connection,
                                transport: {
                                  kind: "mcp",
                                  url:
                                    current.connection.transport.kind === "mcp" ? current.connection.transport.url : "",
                                },
                              },
                            }
                          : current,
                      )
                    }
                  />
                  <span>
                    <span className="block font-medium">{dict.transportMcp}</span>
                    <span className="mt-1 block text-xs leading-5 text-muted-foreground">{dict.transportMcpHint}</span>
                  </span>
                </label>
              </div>
            </fieldset>
            {editor.connection.transport.kind === "mcp" && (
              <label className="block space-y-1.5 text-sm">
                <span className="font-medium">{dict.transportMcp}</span>
                <Input
                  value={editor.connection.transport.url}
                  placeholder={dict.mcpUrlPlaceholder}
                  spellCheck={false}
                  disabled={locked}
                  onChange={(event) =>
                    setEditor((current) =>
                      current
                        ? {
                            ...current,
                            connection: {
                              ...current.connection,
                              transport: { kind: "mcp", url: event.target.value },
                            },
                          }
                        : current,
                    )
                  }
                />
              </label>
            )}
            <label className="block space-y-1.5 text-sm">
              <span className="font-medium">{dict.credentialLabel}</span>
              <Textarea
                className="min-h-24 font-mono text-xs"
                value={editor.credential}
                placeholder={`${credentialExample(editor.connection.kind)}${editor.isNew ? "" : dict.credentialPlaceholderSuffix}`}
                disabled={locked}
                spellCheck={false}
                onChange={(event) =>
                  setEditor((current) => (current ? { ...current, credential: event.target.value } : current))
                }
              />
            </label>
          </form>
        </Dialog>
      )}

      {deletingConnection && (
        <ConfirmDialog
          title={dict.deleteTitle}
          description={
            <>
              <p>{dict.deleteDescription}</p>
              <p className="font-medium text-foreground">{deletingConnection.label}</p>
            </>
          }
          confirmLabel={dict.delete}
          confirmingLabel={dict.deleting}
          cancelLabel={dict.cancel}
          closeLabel={dict.close}
          busy={busy?.action === "delete"}
          onClose={() => setDeletingConnection(null)}
          onConfirm={() => void removeConnection()}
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

function createEditor(connection: Connection, isNew: boolean): EditorState {
  const draft = { connection: structuredClone(connection), credential: "" };
  return { ...draft, isNew, originalKind: connection.kind, initial: JSON.stringify(draft) };
}

function needsEndpoint(kind: ConnectionKind): boolean {
  return kind === "s3" || kind === "http" || kind === "snowflake";
}

/** Examples for the credential placeholder; language-independent examples. */
function credentialExample(kind: ConnectionKind): string {
  switch (kind) {
    case "sqlite":
      return "sqlite:/path/to.db?mode=ro";
    case "postgres":
      return "postgres://user:password@host/database";
    case "s3":
      return '{"accessKeyId":"…","secretAccessKey":"…","region":"us-east-1"}';
    case "http":
      return '{"bearer":"…","dataPath":"data","pagination":{"tokenParam":"cursor","tokenPath":"next"},"primaryKey":["id"]}';
    case "snowflake":
      return '{"token":"…","database":"ANALYTICS","schema":"PUBLIC","warehouse":"COMPUTE_WH","role":"ANALYST"}';
    case "mcp":
      return '{"bearer":"…"}';
  }
}
