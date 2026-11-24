import { useCallback, useEffect, useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import type {
  ConnectionProfile,
  ModelEndpoint,
  ModelSettings,
  PolicyAction,
  ProjectPolicy,
  TestOutcome,
  ToolCategory,
} from "@/lib/generated";
import { api } from "@/lib/api";
import {
  categoryLabel,
  driverLabel,
  policyActionLabel,
  toolLabel,
} from "@/lib/labels";

export function SettingsView({ disabled }: { disabled: boolean }) {
  const [settings, setSettings] = useState<ModelSettings | null>(null);
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [dsns, setDsns] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);

  const load = useCallback(async () => {
    try {
      const [nextSettings, nextConnections, nextPolicy] = await Promise.all([
        api.modelSettings(),
        api.connections(),
        api.projectPolicy(),
      ]);
      setSettings(nextSettings);
      setConnections(nextConnections);
      setPolicy(nextPolicy);
    } catch (caught) {
      setError(String(caught));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const saveModel = useCallback(async () => {
    if (!settings) {
      return;
    }
    setBusy("正在保存模型设置");
    setError(null);
    setOutcome(null);
    try {
      const saved = await api.saveModelSettings(settings);
      setSettings(saved);
      setNoticeText(setOutcome, "模型设置已保存。");
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [settings]);

  const saveKey = useCallback(
    async (endpoint: ModelEndpoint) => {
      setBusy("正在写入钥匙串");
      setError(null);
      try {
        await api.saveModelCredential(endpoint.id, keys[endpoint.id] ?? "");
        setKeys((current) => ({ ...current, [endpoint.id]: "" }));
        setNoticeText(setOutcome, "凭证已写入系统钥匙串。");
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [keys],
  );

  const testModel = useCallback(async (endpoint: ModelEndpoint) => {
    setBusy("正在测试模型端点");
    setError(null);
    try {
      setOutcome(await api.testModel(endpoint.id));
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const saveConnection = useCallback(
    async (connection: ConnectionProfile) => {
      setBusy("正在保存数据库连接");
      setError(null);
      try {
        const next = await api.saveConnection(
          connection,
          dsns[connection.id] ?? undefined,
        );
        setConnections(next);
        setDsns((current) => ({ ...current, [connection.id]: "" }));
        setNoticeText(setOutcome, "连接已保存，DSN 只保存在系统钥匙串。");
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [dsns],
  );

  const removeConnection = useCallback(async (id: string) => {
    setBusy("正在删除数据库连接");
    setError(null);
    try {
      setConnections(await api.deleteConnection(id));
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const testConnection = useCallback(async (id: string) => {
    setBusy("正在测试数据库连接");
    setError(null);
    try {
      setOutcome(await api.testConnection(id));
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  const revoke = useCallback(
    async (tool: string, target: string, category: ToolCategory) => {
      setBusy("正在撤销项目授权");
      setError(null);
      try {
        setPolicy(await api.revokeGrant(tool, target, category));
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [],
  );

  const locked = disabled || busy !== null;

  const revokeConnection = useCallback(
    async (connectionId: string, resource: string, action: PolicyAction) => {
      setBusy("正在撤销连接授权");
      setError(null);
      try {
        setPolicy(
          await api.revokeConnectionGrant(connectionId, resource, action),
        );
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [],
  );

  return (
    <div className="space-y-4">
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}
      {outcome && (
        <div
          className={
            outcome.ok
              ? "rounded-md border border-success/40 bg-success/5 px-4 py-3 text-sm text-success"
              : "rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive"
          }
        >
          {outcome.detail}
        </div>
      )}

      <Card>
        <CardHeader>
          <CardTitle>模型端点</CardTitle>
          <CardDescription>
            只支持 OpenAI 兼容的 Chat Completions
            接口；凭证写入系统钥匙串，绝不进入工作区文件或容器。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3">
          {settings?.endpoints.length === 0 && (
            <p className="text-sm text-muted-foreground">
              还没有配置模型端点。
            </p>
          )}
          {settings?.endpoints.map((endpoint, index) => (
            <div
              key={`${endpoint.id}-${index}`}
              className="space-y-2 rounded-md border p-3"
            >
              <div className="grid gap-2 md:grid-cols-3">
                <Input
                  value={endpoint.label}
                  placeholder="名称"
                  disabled={locked}
                  onChange={(event) =>
                    setSettings(
                      updateEndpoint(settings, index, {
                        label: event.target.value,
                      }),
                    )
                  }
                />
                <Input
                  value={endpoint.baseUrl}
                  placeholder="https://127.0.0.1:11434/v1"
                  disabled={locked}
                  spellCheck={false}
                  onChange={(event) =>
                    setSettings(
                      updateEndpoint(settings, index, {
                        baseUrl: event.target.value,
                      }),
                    )
                  }
                />
                <Input
                  value={endpoint.model}
                  placeholder="模型名"
                  disabled={locked}
                  spellCheck={false}
                  onChange={(event) =>
                    setSettings(
                      updateEndpoint(settings, index, {
                        model: event.target.value,
                      }),
                    )
                  }
                />
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Input
                  type="password"
                  className="max-w-xs"
                  value={keys[endpoint.id] ?? ""}
                  placeholder="API Key（留空表示无密钥）"
                  disabled={locked || !endpoint.id}
                  onChange={(event) =>
                    setKeys((current) => ({
                      ...current,
                      [endpoint.id]: event.target.value,
                    }))
                  }
                />
                <Button
                  size="sm"
                  variant="outline"
                  disabled={locked || !endpoint.id}
                  onClick={() => void saveKey(endpoint)}
                >
                  <KeyRound />
                  保存密钥
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={locked || !endpoint.id}
                  onClick={() => void testModel(endpoint)}
                >
                  测试
                </Button>
                {settings.endpointId === endpoint.id && (
                  <Badge variant="secondary">当前默认</Badge>
                )}
                {endpoint.baseUrl.startsWith("http://") && (
                  <Badge variant="destructive">明文 HTTP</Badge>
                )}
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={locked}
                  onClick={() => {
                    if (!settings) {
                      return;
                    }
                    setSettings({
                      ...settings,
                      endpoints: settings.endpoints.filter(
                        (_, i) => i !== index,
                      ),
                      endpointId:
                        settings.endpointId === endpoint.id
                          ? null
                          : settings.endpointId,
                    });
                  }}
                >
                  移除
                </Button>
              </div>
            </div>
          ))}
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              variant="outline"
              disabled={locked}
              onClick={() => {
                if (!settings) {
                  return;
                }
                setSettings({
                  ...settings,
                  endpoints: [
                    ...settings.endpoints,
                    {
                      id: "",
                      label: "",
                      baseUrl: "",
                      model: "",
                      credentialRef: "",
                    },
                  ],
                });
              }}
            >
              <Plus />
              添加端点
            </Button>
            <Button
              size="sm"
              disabled={locked || !settings}
              onClick={() => void saveModel()}
            >
              保存模型设置
            </Button>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>数据库连接</CardTitle>
          <CardDescription>
            仅支持只读连接；执行时再次强制只读事务。DSN 只保存在系统钥匙串。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3">
          {connections.length === 0 && (
            <p className="text-sm text-muted-foreground">
              还没有配置数据库连接。
            </p>
          )}
          {connections.map((connection) => (
            <div
              key={connection.id}
              className="space-y-2 rounded-md border p-3"
            >
              <div className="flex flex-wrap items-center gap-2 text-sm">
                <Badge variant="outline">
                  {driverLabel(connection.driver)}
                </Badge>
                <span className="font-medium">{connection.label}</span>
                <span className="font-mono text-xs text-muted-foreground">
                  {connection.id}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Input
                  type="password"
                  className="max-w-md"
                  value={dsns[connection.id] ?? ""}
                  placeholder="DSN（留空表示不修改）"
                  disabled={locked}
                  spellCheck={false}
                  onChange={(event) =>
                    setDsns((current) => ({
                      ...current,
                      [connection.id]: event.target.value,
                    }))
                  }
                />
                <Button
                  size="sm"
                  variant="outline"
                  disabled={locked}
                  onClick={() => void saveConnection(connection)}
                >
                  保存
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={locked}
                  onClick={() => void testConnection(connection.id)}
                >
                  测试
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={locked}
                  onClick={() => void removeConnection(connection.id)}
                >
                  <Trash2 />
                  删除
                </Button>
              </div>
            </div>
          ))}
          <Button
            size="sm"
            variant="outline"
            disabled={locked}
            onClick={() =>
              setConnections([
                ...connections,
                {
                  id: "",
                  label: "新连接",
                  driver: "sqlite",
                  readOnly: true,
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

      <Card>
        <CardHeader>
          <CardTitle>项目授权</CardTitle>
          <CardDescription>
            永久允许写入工作区的
            .ledger/policy.json；连接授权按（连接、资源、动作）撤销。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          {policy?.grants.length === 0 &&
            policy.connectionGrants.length === 0 && (
              <p className="text-sm text-muted-foreground">没有永久授权。</p>
            )}
          {policy?.connectionGrants.map((grant) => (
            <div
              key={`${grant.connectionId}-${grant.resource}-${grant.action}-${grant.fingerprint}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
            >
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant="outline">连接授权</Badge>
                <span className="font-mono">{grant.connectionId}</span>
                <span>
                  {grant.resource === "*" ? "全部资源" : grant.resource}
                </span>
                <span className="text-muted-foreground">
                  {policyActionLabel(grant.action)}
                </span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={locked}
                onClick={() =>
                  void revokeConnection(
                    grant.connectionId,
                    grant.resource,
                    grant.action,
                  )
                }
              >
                撤销
              </Button>
            </div>
          ))}
          {policy?.grants.map((grant) => (
            <div
              key={`${grant.tool}-${grant.target}-${grant.category}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-md border px-3 py-2 text-xs"
            >
              <span className="flex flex-wrap items-center gap-2">
                <Badge variant="outline">{toolLabel(grant.tool)}</Badge>
                <span className="font-mono">{grant.target.split("#")[0]}</span>
                <span className="text-muted-foreground">
                  {categoryLabel(grant.category)}
                </span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                disabled={locked}
                onClick={() =>
                  void revoke(grant.tool, grant.target, grant.category)
                }
              >
                撤销
              </Button>
            </div>
          ))}
        </CardContent>
      </Card>
    </div>
  );
}

function updateEndpoint(
  settings: ModelSettings | null,
  index: number,
  patch: Partial<ModelEndpoint>,
): ModelSettings | null {
  if (!settings) {
    return settings;
  }
  return {
    ...settings,
    endpoints: settings.endpoints.map((endpoint, i) =>
      i === index ? { ...endpoint, ...patch } : endpoint,
    ),
  };
}

function setNoticeText(
  setOutcome: (value: TestOutcome) => void,
  detail: string,
) {
  setOutcome({ ok: true, detail });
}
