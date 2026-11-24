import { useCallback, useEffect, useState } from "react";
import { KeyRound, Plus } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { api, type SessionRef } from "@/lib/api";
import type { ModelEndpoint, ModelSettings, TestOutcome } from "@/lib/generated";

import { Notice } from "./notice";

export function ModelEndpointsCard({ disabled, target }: { disabled: boolean; target?: SessionRef }) {
  const [settings, setSettings] = useState<ModelSettings | null>(null);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);
  const scope = target?.scope;
  const sessionId = target?.sessionId ?? null;
  const ref = scope ? { scope, sessionId } : undefined;

  const load = useCallback(async () => {
    try {
      setSettings(await api.modelSettings(scope ? { scope, sessionId } : undefined));
    } catch (caught) {
      setError(String(caught));
    }
  }, [scope, sessionId]);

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
      setSettings(await api.saveModelSettings(settings, ref));
      setOutcome({ ok: true, detail: "模型设置已保存。" });
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, [settings, scope, sessionId]);

  const saveKey = useCallback(
    async (endpoint: ModelEndpoint) => {
      setBusy("正在写入钥匙串");
      setError(null);
      try {
        await api.saveModelCredential(endpoint.id, keys[endpoint.id] ?? "", ref);
        setKeys((current) => ({ ...current, [endpoint.id]: "" }));
        setOutcome({ ok: true, detail: "凭证已写入系统钥匙串。" });
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [keys, scope, sessionId],
  );

  const testModel = useCallback(
    async (endpoint: ModelEndpoint) => {
      setBusy("正在测试模型端点");
      setError(null);
      try {
        setOutcome(await api.testModel(endpoint.id, ref));
      } catch (caught) {
        setError(String(caught));
      } finally {
        setBusy(null);
      }
    },
    [scope, sessionId],
  );

  const locked = disabled || busy !== null;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <Card>
        <CardHeader>
          <CardTitle>模型端点</CardTitle>
          <CardDescription>
            只支持 OpenAI 兼容的 Chat Completions 接口；凭证写入系统钥匙串，绝不进入工作区文件或容器。
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3">
          {settings?.endpoints.length === 0 && <p className="text-sm text-muted-foreground">还没有配置模型端点。</p>}
          {settings?.endpoints.map((endpoint, index) => (
            <div key={`${endpoint.id}-${index}`} className="space-y-2 rounded-md border p-3">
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
                {settings.endpointId === endpoint.id && <Badge variant="secondary">当前默认</Badge>}
                {endpoint.baseUrl.startsWith("http://") && <Badge variant="destructive">明文 HTTP</Badge>}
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
                      endpoints: settings.endpoints.filter((_, i) => i !== index),
                      endpointId: settings.endpointId === endpoint.id ? null : settings.endpointId,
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
            <Button size="sm" disabled={locked || !settings} onClick={() => void saveModel()}>
              保存模型设置
            </Button>
          </div>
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
    endpoints: settings.endpoints.map((endpoint, i) => (i === index ? { ...endpoint, ...patch } : endpoint)),
  };
}
