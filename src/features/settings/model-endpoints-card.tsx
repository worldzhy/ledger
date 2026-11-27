import { useCallback, useEffect, useState } from "react";
import { Plus } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ModelEndpoint, ModelSettings, TestOutcome } from "@/lib/generated";

import { Notice } from "./notice";

export function ModelEndpointsCard({ disabled }: { disabled: boolean }) {
  const dict = useDictionary().settings.modelEndpoints;
  const [settings, setSettings] = useState<ModelSettings | null>(null);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [hints, setHints] = useState<Record<string, string>>({});
  const [savedState, setSavedState] = useState<string>("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);

  const load = useCallback(async () => {
    try {
      const [saved, keyHints] = await Promise.all([api.modelSettings(), api.modelKeyHints()]);
      setSettings(saved);
      setHints(keyHints);
      setSavedState(JSON.stringify({ settings: saved, keys: {} }));
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  /**
   * Persists endpoints and every typed key in one action. New endpoints get
   * their identifier when added, so keys can be stored in the same pass.
   */
  const persist = useCallback(async (): Promise<ModelSettings | null> => {
    if (!settings) {
      return null;
    }
    const saved = await api.saveModelSettings(settings);
    const pending = saved.endpoints
      .map((endpoint) => ({ id: endpoint.id, key: (keys[endpoint.id] ?? "").trim() }))
      .filter((item) => item.key.length > 0);
    for (const item of pending) {
      await api.saveModelCredential(item.id, item.key);
    }
    setSettings(saved);
    setHints(await api.modelKeyHints());
    setSavedState(JSON.stringify({ settings: saved, keys }));
    return saved;
  }, [settings, keys]);

  const saveModel = useCallback(async () => {
    setBusy(dict.busySave);
    setError(null);
    setOutcome(null);
    try {
      await persist();
      setOutcome({ ok: true, detail: dict.saveOutcome });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [persist, dict]);

  const testModel = useCallback(
    async (endpoint: ModelEndpoint) => {
      setBusy(dict.busyTest);
      setError(null);
      setOutcome(null);
      try {
        const saved = await persist();
        if (!saved) {
          return;
        }
        setOutcome(await api.testModel(endpoint.id));
      } catch (caught) {
        setError(errorMessage(caught));
      } finally {
        setBusy(null);
      }
    },
    [persist, dict],
  );

  const locked = disabled || busy !== null;
  const dirty = savedState !== "" && JSON.stringify({ settings, keys }) !== savedState;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <div className="flex items-start justify-between gap-3">
        <p className="text-xs text-muted-foreground">{dict.helper}</p>
        {dirty && (
          <Button size="sm" disabled={locked || !settings} onClick={() => void saveModel()}>
            {dict.saveChanges}
          </Button>
        )}
      </div>
      {settings?.endpoints.length === 0 && <p className="text-sm text-muted-foreground">{dict.empty}</p>}
      {settings?.endpoints.map((endpoint, index) => {
        const hint = hints[endpoint.id];
        return (
          <div key={endpoint.id}>
            <div className="grid items-center gap-2 lg:grid-cols-[150px_minmax(0,1.5fr)_minmax(0,1fr)_minmax(0,1.3fr)_auto]">
              <Input
                value={endpoint.label}
                placeholder={dict.labelPlaceholder}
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
                placeholder="https://api.deepseek.com"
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
                placeholder={dict.modelPlaceholder}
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
              <Input
                type="password"
                value={keys[endpoint.id] ?? ""}
                placeholder={hint ? `${dict.keySavedHint} ${hint}` : dict.keyPlaceholder}
                disabled={locked}
                autoComplete="off"
                onChange={(event) =>
                  setKeys((current) => ({
                    ...current,
                    [endpoint.id]: event.target.value,
                  }))
                }
              />
              <div className="flex items-center justify-end gap-1">
                {settings.endpointId === endpoint.id && <Badge variant="secondary">{dict.defaultBadge}</Badge>}
                {endpoint.baseUrl.startsWith("http://") && <Badge variant="destructive">HTTP</Badge>}
                <Button size="sm" variant="outline" disabled={locked} onClick={() => void testModel(endpoint)}>
                  {dict.test}
                </Button>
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
                  {dict.remove}
                </Button>
              </div>
            </div>
          </div>
        );
      })}
      <div>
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
                  id: crypto.randomUUID(),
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
          {dict.addEndpoint}
        </Button>
      </div>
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
