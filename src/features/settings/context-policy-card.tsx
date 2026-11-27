import { useCallback, useEffect, useState } from "react";

import { X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ContextPolicy, ModelEndpointView, ProjectPolicy, SamplePolicy, TestOutcome } from "@/lib/generated";

import { Notice } from "./notice";

/** Mirrors the backend column-name normalisation used for whitelist matching. */
function normalizedColumn(name: string): string {
  return name.replace(/[^\p{L}\p{N}]/gu, "").toLowerCase();
}

function splitColumns(text: string): string[] {
  return text
    .split(/[,，;；\n\r\t]+/)
    .map((part) => part.trim())
    .filter(Boolean);
}

function mergeColumns(existing: string[], additions: string[]): string[] {
  const seen = new Set(existing.map(normalizedColumn));
  const merged = [...existing];
  for (const name of additions) {
    const key = normalizedColumn(name);
    if (!key || seen.has(key)) {
      continue;
    }
    seen.add(key);
    merged.push(name);
  }
  return merged;
}

export function ContextPolicyCard({
  disabled,
  policy,
  onChange,
}: {
  disabled: boolean;
  policy: ProjectPolicy | null;
  onChange: (policy: ProjectPolicy) => void;
}) {
  const [sampleColumns, setSampleColumns] = useState<string[]>([]);
  const [columnDraft, setColumnDraft] = useState("");
  const [endpoints, setEndpoints] = useState<ModelEndpointView[]>([]);
  const [endpointsError, setEndpointsError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<TestOutcome | null>(null);
  const copy = useDictionary().settings.contextPolicy;

  useEffect(() => {
    if (policy) {
      setSampleColumns(policy.context.samples.columns);
    }
  }, [policy]);

  useEffect(() => {
    let active = true;
    api
      .modelEndpointViews()
      .then((views) => {
        if (active) {
          setEndpoints(views);
          setEndpointsError(null);
        }
      })
      .catch((caught) => {
        if (active) {
          setEndpointsError(errorMessage(caught));
        }
      });
    return () => {
      active = false;
    };
  }, []);

  const updateContext = useCallback(
    (patch: Partial<ContextPolicy>) => {
      if (!policy) {
        return;
      }
      onChange({ ...policy, context: { ...policy.context, ...patch } });
    },
    [onChange, policy],
  );

  const updateSamples = useCallback(
    (patch: Partial<SamplePolicy>) => {
      if (!policy) {
        return;
      }
      onChange({
        ...policy,
        context: {
          ...policy.context,
          samples: { ...policy.context.samples, ...patch },
        },
      });
    },
    [onChange, policy],
  );

  const commitDraft = useCallback(() => {
    if (!columnDraft.trim()) {
      return;
    }
    setSampleColumns((current) => mergeColumns(current, splitColumns(columnDraft)));
    setColumnDraft("");
  }, [columnDraft]);

  const saveContext = useCallback(async () => {
    if (!policy) {
      return;
    }
    setBusy(copy.busySave);
    setError(null);
    try {
      const columns = mergeColumns(sampleColumns, splitColumns(columnDraft));
      const saved = await api.saveContextPolicy({
        ...policy.context,
        samples: {
          ...policy.context.samples,
          columns,
        },
      });
      onChange(saved);
      setSampleColumns(saved.context.samples.columns);
      setColumnDraft("");
      setOutcome({ ok: true, detail: copy.saveOutcome });
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, [columnDraft, onChange, policy, sampleColumns, copy]);

  const locked = disabled || busy !== null;
  const allowedEndpoints = policy?.context.samples.allowedEndpoints ?? [];
  const columnsLocked = locked || !policy || allowedEndpoints.length === 0;

  const toggleEndpoint = (id: string) => {
    const next = allowedEndpoints.includes(id)
      ? allowedEndpoints.filter((value) => value !== id)
      : [...allowedEndpoints, id];
    updateSamples({ allowedEndpoints: next });
  };

  const groups = [
    { key: "private", label: copy.privateEndpoints, hint: copy.privateEndpointsHint, private: true },
    { key: "public", label: copy.publicEndpoints, hint: copy.publicEndpointsHint, private: false },
  ] as const;

  return (
    <div className="space-y-4">
      <Notice error={error} outcome={outcome} />
      <div className="space-y-6">
        <div className="space-y-3">
          <div>
            <h4 className="text-xs font-medium">{copy.sampleSectionTitle}</h4>
            <p className="mt-0.5 text-xs text-muted-foreground">{copy.sampleSectionHint}</p>
          </div>
          {endpointsError && <p className="text-xs text-destructive">{endpointsError}</p>}
          {groups.map((group) => {
            const items = endpoints.filter((endpoint) => endpoint.isPrivate === group.private);
            return (
              <div key={group.key} className="space-y-1.5">
                <p className="text-xs font-medium">
                  {group.label}
                  <span className="ml-1.5 text-[11px] font-normal text-muted-foreground">{group.hint}</span>
                </p>
                {items.length === 0 ? (
                  <p className="text-[11px] text-muted-foreground">
                    {copy.noEndpoints}
                    {group.label}。
                  </p>
                ) : (
                  <ul className="space-y-1.5">
                    {items.map((endpoint) => (
                      <li key={endpoint.id}>
                        <label className="flex items-start gap-2 text-xs">
                          <input
                            type="checkbox"
                            className="mt-0.5"
                            checked={allowedEndpoints.includes(endpoint.id)}
                            disabled={locked || !policy}
                            onChange={() => toggleEndpoint(endpoint.id)}
                          />
                          <span className="min-w-0">
                            <span className="font-medium">{endpoint.label}</span>
                            <span className="block break-all font-mono text-[11px] text-muted-foreground">
                              {endpoint.model} · {endpoint.baseUrl}
                            </span>
                          </span>
                        </label>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            );
          })}
          <p className="text-[11px] text-muted-foreground">{copy.fullFileNote}</p>
          <div className="grid gap-3 md:grid-cols-2">
            <label className="space-y-1 text-xs text-muted-foreground">
              {copy.rowsPerFile}
              <Input
                type="number"
                min={1}
                max={5}
                value={policy?.context.samples.rows ?? 3}
                disabled={locked || !policy || allowedEndpoints.length === 0}
                onChange={(event) => updateSamples({ rows: Math.min(5, Math.max(1, Number(event.target.value) || 1)) })}
              />
            </label>
            <div className="space-y-1 text-xs text-muted-foreground">
              <div className="flex items-baseline justify-between">
                <span>{copy.whitelistColumns}</span>
                <span className="text-[11px] tabular-nums">
                  {sampleColumns.length} {copy.columnCountSuffix}
                </span>
              </div>
              <div className="flex min-h-9 flex-wrap content-start items-center gap-1 rounded-md border border-input px-1.5 py-1">
                {sampleColumns.map((column) => (
                  <span
                    key={column}
                    className="inline-flex items-center gap-0.5 rounded bg-muted py-0.5 pl-1.5 pr-0.5 text-[11px] text-foreground"
                  >
                    {column}
                    <button
                      type="button"
                      className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
                      aria-label={`${copy.removeColumnAria} ${column}`}
                      disabled={columnsLocked}
                      onClick={() => setSampleColumns((current) => current.filter((value) => value !== column))}
                    >
                      <X className="size-3" />
                    </button>
                  </span>
                ))}
                <input
                  className="h-6 min-w-24 flex-1 bg-transparent text-xs text-foreground outline-none placeholder:text-muted-foreground disabled:opacity-50"
                  value={columnDraft}
                  placeholder={sampleColumns.length === 0 ? copy.columnInputEmpty : copy.columnInputMore}
                  disabled={columnsLocked}
                  spellCheck={false}
                  onChange={(event) => setColumnDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" || event.key === "," || event.key === "，") {
                      event.preventDefault();
                      commitDraft();
                    } else if (event.key === "Backspace" && columnDraft === "" && sampleColumns.length > 0) {
                      event.preventDefault();
                      setSampleColumns((current) => current.slice(0, -1));
                    }
                  }}
                  onBlur={commitDraft}
                  onPaste={(event) => {
                    const text = event.clipboardData.getData("text");
                    if (!/[,，;；\n\r\t]/.test(text)) {
                      return;
                    }
                    event.preventDefault();
                    setSampleColumns((current) => mergeColumns(current, splitColumns(text)));
                  }}
                />
              </div>
              <span className="block text-[11px]">{copy.columnSeparatorsHint}</span>
            </div>
          </div>
        </div>

        <div className="space-y-3">
          <div>
            <h4 className="text-xs font-medium">{copy.budgetSectionTitle}</h4>
            <p className="mt-0.5 text-xs text-muted-foreground">{copy.budgetSectionHint}</p>
          </div>
          <label className="block max-w-xs space-y-1 text-xs text-muted-foreground">
            {copy.tokenBudget}
            <Input
              type="number"
              min={0}
              value={policy?.context.tokenBudget ?? 12000}
              disabled={locked || !policy}
              onChange={(event) => updateContext({ tokenBudget: Math.max(0, Number(event.target.value) || 0) })}
            />
          </label>
        </div>

        <div>
          <Button size="sm" disabled={locked || !policy} onClick={() => void saveContext()}>
            {copy.save}
          </Button>
        </div>
      </div>
    </div>
  );
}
