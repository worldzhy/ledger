import { useCallback, useEffect, useState } from "react";
import { Plus, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { api, errorMessage, type SessionRef } from "@/lib/api";
import type { ConnectionProfile, DbDriver, TestOutcome } from "@/lib/generated";
import { driverLabel } from "@/lib/labels";

import { Notice } from "./notice";

const ENDPOINT_PLACEHOLDERS: Record<DbDriver, string> = {
  sqlite: "",
  postgres: "",
  s3: "s3://bucket/prefix",
  http: "https://api.example.com/v1/orders",
  snowflake: "https://<org>-<account>.snowflakecomputing.com",
};

const CREDENTIAL_PLACEHOLDERS: Record<DbDriver, string> = {
  sqlite: "sqlite:/path/to.db?mode=ro（留空表示不修改）",
  postgres: "postgres://user:password@host/database（留空表示不修改）",
  s3: '{"accessKeyId":"…","secretAccessKey":"…","region":"us-east-1"}（留空表示不修改）',
  http: '{"bearer":"…","dataPath":"data","pagination":{"tokenParam":"cursor","tokenPath":"next"},"primaryKey":["id"]}（留空表示不修改；公开接口可留空）',
  snowflake:
    '{"token":"…","database":"ANALYTICS","schema":"PUBLIC","warehouse":"COMPUTE_WH","role":"ANALYST"}（留空表示不修改）',
};

export function ConnectionsCard({ disabled, target }: { disabled: boolean; target?: SessionRef }) {
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [credentials, setCredentials] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);
  const scope = target?.scope;
  const sessionId = target?.sessionId ?? null;
  const ref = scope ? { scope, sessionId } : undefined;

  const load = useCallback(async () => {
    try {
      setConnections(await api.connections(scope ? { scope, sessionId } : undefined));
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, [scope, sessionId]);

  useEffect(() => {
    void load();
  }, [load]);

  const saveConnection = useCallback(
    async (connection: ConnectionProfile) => {
      setBusy("正在保存连接");
      setError(null);
      try {
        setConnections(await api.saveConnection(connection, credentials[connection.id] ?? undefined, ref));
        setCredentials((current) => ({ ...current, [connection.id]: "" }));
        setOutcome({ ok: true, detail: "连接已保存，凭证只保存在系统钥匙串。" });
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [credentials, scope, sessionId],
  );

  const removeConnection = useCallback(
    async (id: string) => {
      setBusy("正在删除连接");
      setError(null);
      try {
        setConnections(await api.deleteConnection(id, ref));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [scope, sessionId],
  );

  const testConnection = useCallback(
    async (id: string) => {
      setBusy("正在测试连接");
      setError(null);
      try {
        setOutcome(await api.testConnection(id, ref));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [scope, sessionId],
  );

  const updateConnection = (index: number, patch: Partial<ConnectionProfile>) => {
    setConnections((current) =>
      current.map((connection, position) => (position === index ? { ...connection, ...patch } : connection)),
    );
  };

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <Card>
        <CardHeader>
          <CardTitle>数据连接</CardTitle>
          <CardDescription>
            只支持只读连接；SQL 填 DSN，S3/HTTP 填连接器约定的 JSON。凭证只保存在系统钥匙串。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3">
          {connections.length === 0 && <p className="text-sm text-muted-foreground">还没有配置数据连接。</p>}
          {connections.map((connection, index) => {
            const isNew = connection.id === "";
            const needsEndpoint =
              connection.driver === "s3" || connection.driver === "http" || connection.driver === "snowflake";
            return (
              <div key={connection.id || `new-${index}`} className="space-y-2 rounded-md border p-3">
                <div className="flex flex-wrap items-center gap-2 text-sm">
                  {isNew ? (
                    <select
                      className="h-9 rounded-md border border-input bg-transparent px-3 text-sm"
                      value={connection.driver}
                      disabled={locked}
                      onChange={(event) => updateConnection(index, { driver: event.target.value as DbDriver })}
                    >
                      <option value="sqlite">SQLite</option>
                      <option value="postgres">PostgreSQL</option>
                      <option value="s3">S3</option>
                      <option value="http">HTTP</option>
                      <option value="snowflake">Snowflake</option>
                    </select>
                  ) : (
                    <Badge variant="outline">{driverLabel(connection.driver)}</Badge>
                  )}
                  <Input
                    className="max-w-xs"
                    value={connection.label}
                    placeholder="连接名称"
                    disabled={locked}
                    onChange={(event) => updateConnection(index, { label: event.target.value })}
                  />
                  {!isNew && <span className="font-mono text-xs text-muted-foreground">{connection.id}</span>}
                </div>
                {needsEndpoint && (
                  <Input
                    value={connection.endpoint}
                    placeholder={ENDPOINT_PLACEHOLDERS[connection.driver]}
                    disabled={locked}
                    spellCheck={false}
                    onChange={(event) => updateConnection(index, { endpoint: event.target.value })}
                  />
                )}
                <Textarea
                  className="min-h-16 font-mono text-xs"
                  value={credentials[connection.id] ?? ""}
                  placeholder={CREDENTIAL_PLACEHOLDERS[connection.driver]}
                  disabled={locked}
                  spellCheck={false}
                  onChange={(event) =>
                    setCredentials((current) => ({
                      ...current,
                      [connection.id]: event.target.value,
                    }))
                  }
                />
                <div className="flex flex-wrap items-center gap-2">
                  <Button size="sm" variant="outline" disabled={locked} onClick={() => void saveConnection(connection)}>
                    保存
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={locked || isNew}
                    onClick={() => void testConnection(connection.id)}
                  >
                    测试
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={locked || isNew}
                    onClick={() => void removeConnection(connection.id)}
                  >
                    <Trash2 />
                    删除
                  </Button>
                </div>
              </div>
            );
          })}
          <Button
            size="sm"
            variant="outline"
            disabled={locked || connections.some((connection) => connection.id === "")}
            onClick={() =>
              setConnections([
                ...connections,
                {
                  id: "",
                  label: "新连接",
                  driver: "sqlite",
                  readOnly: true,
                  endpoint: "",
                  credentialRef: "",
                },
              ])
            }
          >
            <Plus />
            添加连接
          </Button>
        </CardContent>
      </Card>
    </div>
  );
}
