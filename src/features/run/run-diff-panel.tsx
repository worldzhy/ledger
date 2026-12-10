import { useEffect, useRef, useState } from "react";
import { GitCompareArrows, Loader2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Input } from "@/components/ui/input";
import { ArtifactPreviewPanel } from "@/features/run/artifact-preview-panel";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ArtifactPreview, DatasetRef, DiffAttempt, TransformRecord } from "@/lib/generated";
import { diffStatusLabel } from "@/lib/labels";

export type RunComparison = {
  leftRunId: string;
  rightRunId: string;
};

type OutputPair = {
  nodeId: string;
  name: string;
  leftTransformId: string;
  rightTransformId: string;
  left: DatasetRef;
  right: DatasetRef;
};

function matchedOutputPairs(transforms: TransformRecord[], comparison: RunComparison): OutputPair[] {
  const rightByNode = new Map(
    transforms
      .filter(
        (record) =>
          record.parentRunId === comparison.rightRunId &&
          record.status === "succeeded" &&
          record.nodeId &&
          record.semanticHash,
      )
      .map((record) => [record.nodeId, record]),
  );

  return transforms
    .filter(
      (record) =>
        record.parentRunId === comparison.leftRunId &&
        record.status === "succeeded" &&
        record.nodeId &&
        record.semanticHash,
    )
    .flatMap<OutputPair>((left) => {
      const right = rightByNode.get(left.nodeId);
      if (!left.nodeId || !left.semanticHash || !right?.semanticHash) return [];
      return [
        {
          nodeId: left.nodeId,
          name: left.name || left.nodeId,
          leftTransformId: left.transformId,
          rightTransformId: right.transformId,
          left: { kind: "transformResult", transformId: left.transformId, semanticHash: left.semanticHash },
          right: { kind: "transformResult", transformId: right.transformId, semanticHash: right.semanticHash },
        },
      ];
    })
    .sort((left, right) => left.nodeId.localeCompare(right.nodeId));
}

export function RunDiffPanel({
  comparison,
  onRunDiff,
}: {
  comparison: RunComparison;
  onRunDiff: (left: DatasetRef, right: DatasetRef, keyColumns: string[]) => Promise<DiffAttempt>;
}) {
  const labels = useDictionary().labels;
  const dict = useDictionary().inspector.runComparison;
  const [pairs, setPairs] = useState<OutputPair[]>([]);
  const [activeNodeId, setActiveNodeId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [keyText, setKeyText] = useState<Record<string, string>>({});
  const [attempts, setAttempts] = useState<Record<string, DiffAttempt>>({});
  const [previews, setPreviews] = useState<Record<string, ArtifactPreview>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busyNodeIds, setBusyNodeIds] = useState<Record<string, boolean>>({});
  const comparisonVersion = useRef(0);
  const requestVersions = useRef<Record<string, number>>({});
  const keyTimers = useRef<Record<string, ReturnType<typeof setTimeout>>>({});

  useEffect(() => {
    const version = ++comparisonVersion.current;
    requestVersions.current = {};
    for (const timer of Object.values(keyTimers.current)) clearTimeout(timer);
    keyTimers.current = {};
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    setAttempts({});
    setPreviews({});
    setErrors({});
    setKeyText({});
    setBusyNodeIds({});
    void (async () => {
      try {
        const transforms = await api.listTransforms();
        if (cancelled) return;
        const nextPairs = matchedOutputPairs(transforms, comparison);
        setPairs(nextPairs);
        setActiveNodeId(nextPairs[0]?.nodeId ?? null);
        for (const pair of nextPairs) void compare(pair, [], version);
      } catch (caught) {
        if (!cancelled) setLoadError(errorMessage(caught));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
      comparisonVersion.current += 1;
      for (const timer of Object.values(keyTimers.current)) clearTimeout(timer);
      keyTimers.current = {};
    };
  }, [comparison]);

  const activePair = pairs.find((pair) => pair.nodeId === activeNodeId) ?? null;
  const activeAttempt = activePair ? attempts[activePair.nodeId] : null;
  const activePreview = activePair ? previews[activePair.nodeId] : null;

  async function compare(pair: OutputPair, keyColumns: string[], version = comparisonVersion.current) {
    const request = (requestVersions.current[pair.nodeId] ?? 0) + 1;
    requestVersions.current[pair.nodeId] = request;
    const isCurrent = () => version === comparisonVersion.current && requestVersions.current[pair.nodeId] === request;
    setBusyNodeIds((current) => ({ ...current, [pair.nodeId]: true }));
    setErrors((current) => ({ ...current, [pair.nodeId]: "" }));
    try {
      const attempt = await onRunDiff(pair.left, pair.right, keyColumns);
      if (!isCurrent()) return;
      setAttempts((current) => ({ ...current, [pair.nodeId]: attempt }));
      if (attempt.record.status === "failed") {
        setPreviews((current) => {
          const next = { ...current };
          delete next[pair.nodeId];
          return next;
        });
        setErrors((current) => ({ ...current, [pair.nodeId]: attempt.message ?? dict.failed }));
        return;
      }
      const preview = await api.datasetPreviewDiff(attempt.record.diffId);
      if (!isCurrent()) return;
      setPreviews((current) => ({ ...current, [pair.nodeId]: preview }));
    } catch (caught) {
      if (isCurrent()) {
        setErrors((current) => ({ ...current, [pair.nodeId]: errorMessage(caught) }));
      }
    } finally {
      if (isCurrent()) {
        setBusyNodeIds((current) => ({ ...current, [pair.nodeId]: false }));
      }
    }
  }

  function updateKeys(pair: OutputPair, value: string) {
    setKeyText((current) => ({ ...current, [pair.nodeId]: value }));
    clearTimeout(keyTimers.current[pair.nodeId]);
    keyTimers.current[pair.nodeId] = setTimeout(() => {
      const keyColumns = value
        .split(",")
        .map((column) => column.trim())
        .filter(Boolean);
      void compare(pair, keyColumns);
    }, 500);
  }

  return (
    <section className="space-y-3 rounded-lg border bg-card/40 p-3">
      <header className="space-y-1.5">
        <h2 className="flex items-center gap-1.5 text-xs font-medium">
          <GitCompareArrows className="size-3.5" />
          {dict.title}
        </h2>
        <dl className="grid gap-1 text-[10px] text-muted-foreground sm:grid-cols-2">
          <div className="min-w-0">
            <dt className="inline">{dict.leftRun}: </dt>
            <dd className="inline break-all font-mono">{comparison.leftRunId}</dd>
          </div>
          <div className="min-w-0">
            <dt className="inline">{dict.rightRun}: </dt>
            <dd className="inline break-all font-mono">{comparison.rightRunId}</dd>
          </div>
        </dl>
      </header>

      {loading ? (
        <div className="flex items-center gap-2 rounded-md border border-dashed p-3 text-xs text-muted-foreground">
          <Loader2 className="size-3.5 animate-spin" />
          {dict.loading}
        </div>
      ) : loadError ? (
        <ErrorNotice message={loadError} variant="compact" />
      ) : pairs.length === 0 ? (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.noPairs}</p>
      ) : (
        <>
          <div
            className="flex max-w-full gap-1 overflow-x-auto border-b pb-2"
            role="tablist"
            aria-label={dict.tabsLabel}
          >
            {pairs.map((pair) => (
              <Button
                key={pair.nodeId}
                type="button"
                role="tab"
                aria-selected={pair.nodeId === activeNodeId}
                size="sm"
                variant={pair.nodeId === activeNodeId ? "secondary" : "ghost"}
                className="h-7 shrink-0 px-2.5 text-xs"
                onClick={() => setActiveNodeId(pair.nodeId)}
              >
                {busyNodeIds[pair.nodeId] && <Loader2 className="size-3 animate-spin" />}
                {pair.name}
              </Button>
            ))}
          </div>

          {activePair && (
            <div role="tabpanel" className="space-y-3">
              <div className="grid gap-1 text-[10px] text-muted-foreground sm:grid-cols-2">
                <span className="break-all font-mono">{activePair.leftTransformId}</span>
                <span className="break-all font-mono">{activePair.rightTransformId}</span>
              </div>
              <div className="flex items-center gap-2">
                <Input
                  aria-label={dict.keyLabel}
                  className="h-8 min-w-48 flex-1 text-xs"
                  value={keyText[activePair.nodeId] ?? ""}
                  placeholder={dict.keyPlaceholder}
                  spellCheck={false}
                  disabled={busyNodeIds[activePair.nodeId]}
                  onChange={(event) => updateKeys(activePair, event.target.value)}
                />
                {busyNodeIds[activePair.nodeId] && (
                  <Loader2 aria-label={dict.comparing} className="size-4 shrink-0 animate-spin text-muted-foreground" />
                )}
              </div>

              {errors[activePair.nodeId] && <ErrorNotice message={errors[activePair.nodeId]} variant="compact" />}

              {activeAttempt && (
                <div className="space-y-2">
                  <div className="flex flex-wrap items-center gap-2 text-xs">
                    <Badge variant={activeAttempt.record.status === "failed" ? "destructive" : "outline"}>
                      {diffStatusLabel(labels, activeAttempt.record.status)}
                    </Badge>
                    {activeAttempt.record.counts && (
                      <span className="text-muted-foreground">
                        {dict.added} {activeAttempt.record.counts.added} · {dict.removed}{" "}
                        {activeAttempt.record.counts.removed} · {dict.changed} {activeAttempt.record.counts.changed} ·{" "}
                        {dict.unchanged} {activeAttempt.record.counts.unchanged}
                      </span>
                    )}
                  </div>
                  {activeAttempt.record.schemaDelta && (
                    <p className="text-[10px] text-muted-foreground">
                      {dict.leftOnly}: {activeAttempt.record.schemaDelta.leftOnly?.length ?? 0} · {dict.rightOnly}:{" "}
                      {activeAttempt.record.schemaDelta.rightOnly?.length ?? 0}
                    </p>
                  )}
                </div>
              )}

              {activePreview && <ArtifactPreviewPanel preview={activePreview} />}
            </div>
          )}
        </>
      )}
    </section>
  );
}
