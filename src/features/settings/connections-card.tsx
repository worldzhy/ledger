import { useCallback, useEffect, useState } from "react";
import { Plus, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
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
};

export function ConnectionsCard({ disabled }: { disabled: boolean }) {
  const copy = useDictionary().settings.connections;
  const [connections, setConnections] = useState<Connection[]>([]);
  const [credentials, setCredentials] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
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

  const saveConnection = useCallback(
    async (connection: Connection) => {
      setBusy(copy.busySave);
      setError(null);
      try {
        setConnections(await api.saveConnection(connection, credentials[connection.connectionId] ?? undefined));
        setCredentials((current) => ({ ...current, [connection.connectionId]: "" }));
        setOutcome({ ok: true, detail: copy.saveOutcome });
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [credentials, copy],
  );

  const removeConnection = useCallback(
    async (id: string) => {
      setBusy(copy.busyDelete);
      setError(null);
      try {
        setConnections(await api.deleteConnection(id));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [copy],
  );

  const testConnection = useCallback(
    async (id: string) => {
      setBusy(copy.busyTest);
      setError(null);
      try {
        setOutcome(await api.testConnection(id));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [copy],
  );

  const updateConnection = (index: number, patch: Partial<Connection>) => {
    setConnections((current) =>
      current.map((connection, position) => (position === index ? { ...connection, ...patch } : connection)),
    );
  };

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <div className="space-y-3">
        <p className="text-xs text-muted-foreground">{copy.helper}</p>
        {connections.length === 0 && <p className="text-sm text-muted-foreground">{copy.empty}</p>}
        {connections.map((connection, index) => {
          const isNew = connection.connectionId === "";
          const needsEndpoint =
            connection.kind === "s3" || connection.kind === "http" || connection.kind === "snowflake";
          const credentialPlaceholder = `${credentialExample(connection.kind)}${copy.credentialPlaceholderSuffix}`;
          return (
            <div key={connection.connectionId || `new-${index}`} className="space-y-2 border-t pt-3">
              <div className="flex flex-wrap items-center gap-2 text-sm">
                {isNew ? (
                  <select
                    className="h-9 rounded-md border border-input bg-transparent px-3 text-sm"
                    value={connection.kind}
                    disabled={locked}
                    onChange={(event) => updateConnection(index, { kind: event.target.value as ConnectionKind })}
                  >
                    <option value="sqlite">SQLite</option>
                    <option value="postgres">PostgreSQL</option>
                    <option value="s3">S3</option>
                    <option value="http">HTTP</option>
                    <option value="snowflake">Snowflake</option>
                  </select>
                ) : (
                  <Badge variant="outline">{connectionKindLabel(connection.kind)}</Badge>
                )}
                <Input
                  className="max-w-xs"
                  value={connection.label}
                  placeholder={copy.labelPlaceholder}
                  disabled={locked}
                  onChange={(event) => updateConnection(index, { label: event.target.value })}
                />
                {!isNew && <span className="font-mono text-xs text-muted-foreground">{connection.connectionId}</span>}
              </div>
              {needsEndpoint && (
                <Input
                  value={connection.endpoint}
                  placeholder={ENDPOINT_PLACEHOLDERS[connection.kind]}
                  disabled={locked}
                  spellCheck={false}
                  onChange={(event) => updateConnection(index, { endpoint: event.target.value })}
                />
              )}
              <Textarea
                className="min-h-16 font-mono text-xs"
                value={credentials[connection.connectionId] ?? ""}
                placeholder={credentialPlaceholder}
                disabled={locked}
                spellCheck={false}
                onChange={(event) =>
                  setCredentials((current) => ({
                    ...current,
                    [connection.connectionId]: event.target.value,
                  }))
                }
              />
              <div className="flex flex-wrap items-center gap-2">
                <Button size="sm" variant="outline" disabled={locked} onClick={() => void saveConnection(connection)}>
                  {copy.save}
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={locked || isNew}
                  onClick={() => void testConnection(connection.connectionId)}
                >
                  {copy.test}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={locked || isNew}
                  onClick={() => void removeConnection(connection.connectionId)}
                >
                  <Trash2 />
                  {copy.delete}
                </Button>
              </div>
            </div>
          );
        })}
        <Button
          size="sm"
          variant="outline"
          disabled={locked || connections.some((connection) => connection.connectionId === "")}
          onClick={() =>
            setConnections([
              ...connections,
              {
                connectionId: "",
                label: copy.newConnectionLabel,
                kind: "sqlite",
                readOnly: true,
                endpoint: "",
                credentialRef: "",
              },
            ])
          }
        >
          <Plus />
          {copy.addConnection}
        </Button>
      </div>
    </div>
  );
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
  }
}
