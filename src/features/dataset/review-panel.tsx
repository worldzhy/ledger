import { useCallback, useEffect, useMemo, useState } from "react";
import { RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { ArtifactPreview, EntryAction, TransformRecord } from "@/lib/generated";
import { resolutionStateLabel, reviewStateLabel } from "@/lib/labels";

/** Columns the control plane reserves on reviewable results (ADR-040). */
const ROW_ID_COLUMN = "_row_id";
const STATUS_COLUMN = "_review_status";
const DETERMINATION_COLUMN = "_determination";

type Phase = "review" | "resolution";
const REVIEW_FILTERS = ["pending", "accepted", "rejected"] as const;
const RESOLUTION_FILTERS = ["resolution_pending", "resolved"] as const;

function countsLabel(
  record: TransformRecord,
  dict: ReturnType<typeof useDictionary>["dataset"]["review"]["countsLabel"],
): string {
  const counts = record.reviewCounts;
  if (!counts) {
    return "—";
  }
  return `${dict.pending} ${counts.reviewPending + counts.resolutionPending} · ${dict.accepted} ${counts.accepted} · ${dict.rejected} ${counts.rejected} · ${dict.resolved} ${counts.resolved}`;
}

/**
 * Two-phase review view (ADR-040): review phase for determined rows
 * (accept/reject/takeover), resolution phase for undetermined and rejected
 * rows (resolve with a final value).
 */
export function ReviewPanel({
  disabled,
  onOpenRun,
  onRetryTransform,
}: {
  disabled: boolean;
  onOpenRun: (runId: string) => void;
  onRetryTransform: (transformId: string) => void | Promise<void>;
}) {
  const labels = useDictionary().labels;
  const dict = useDictionary().dataset.review;
  const formatTime = useFormatTime();
  const [records, setRecords] = useState<TransformRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [phase, setPhase] = useState<Phase>("review");
  const [filter, setFilter] = useState<string>("pending");
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [selectedRows, setSelectedRows] = useState<Set<string>>(new Set());
  const [note, setNote] = useState("");
  const [resolveValue, setResolveValue] = useState("");
  const [resolveColumn, setResolveColumn] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const tracked = useMemo(() => records.filter((record) => record.requiresReview), [records]);
  const active = tracked.find((record) => record.transformId === selectedId) ?? null;

  const currentVersions = useMemo(() => {
    const latest = new Map<string, TransformRecord>();
    for (const record of records) {
      const seen = latest.get(record.name);
      if (!seen || record.startedAt > seen.startedAt) {
        latest.set(record.name, record);
      }
    }
    return new Map([...latest].map(([name, record]) => [name, record.scriptHash]));
  }, [records]);

  function isStale(record: TransformRecord): boolean {
    const current = currentVersions.get(record.name);
    return current !== undefined && current !== record.scriptHash;
  }

  const rowIdIndex = preview ? preview.headers.indexOf(ROW_ID_COLUMN) : -1;
  const rowIds = useMemo(() => {
    if (!preview || rowIdIndex < 0) {
      return [];
    }
    return preview.rows.map((row) => row[rowIdIndex]).filter((id) => id.length > 0);
  }, [preview, rowIdIndex]);

  const resolvableColumns = useMemo(() => {
    if (!preview || !active) {
      return [];
    }
    return (active.reviewableColumns ?? []).filter(
      (column) =>
        preview.headers.includes(column) &&
        column !== ROW_ID_COLUMN &&
        column !== STATUS_COLUMN &&
        column !== DETERMINATION_COLUMN,
    );
  }, [preview, active]);

  const refresh = useCallback(async () => {
    try {
      setRecords(await api.listTransforms());
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    setSelectedId((current) =>
      current && tracked.some((record) => record.transformId === current) ? current : (tracked[0]?.transformId ?? null),
    );
  }, [tracked]);

  useEffect(() => {
    if (!selectedId) {
      setPreview(null);
      return;
    }
    const selected = records.find((record) => record.transformId === selectedId);
    if (!selected || selected.status !== "succeeded") {
      setPreview(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const next = await api.previewTransform(selectedId, filter, 100);
        if (!cancelled) {
          setPreview(next);
          setSelectedRows(new Set());
        }
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [selectedId, filter, records, phase]);

  async function apply(action: EntryAction) {
    if (!selectedId || selectedRows.size === 0) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const updated = await api.reviewTransformRows(selectedId, [...selectedRows], action, note.trim() || undefined);
      setRecords((current) => current.map((record) => (record.transformId === updated.transformId ? updated : record)));
      setNote("");
      setResolveValue("");
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  async function retry() {
    if (!active) {
      return;
    }
    const transformId = active.transformId;
    setBusy(true);
    setError(null);
    try {
      await onRetryTransform(transformId);
      await refresh();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  function toggleRow(rowId: string) {
    setSelectedRows((current) => {
      const next = new Set(current);
      if (next.has(rowId)) {
        next.delete(rowId);
      } else {
        next.add(rowId);
      }
      return next;
    });
  }

  function switchPhase(next: Phase) {
    setPhase(next);
    setFilter(next === "review" ? "pending" : "resolution_pending");
    setSelectedRows(new Set());
  }

  const allSelected = rowIds.length > 0 && rowIds.every((id) => selectedRows.has(id));
  const filters = phase === "review" ? REVIEW_FILTERS : RESOLUTION_FILTERS;

  if (tracked.length === 0) {
    return <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.empty}</p>;
  }

  return (
    <div className="space-y-3 text-xs">
      {error && <p className="rounded-md border border-destructive/50 p-2 text-destructive">{error}</p>}

      <section className="space-y-1">
        <p className="text-[10px] text-muted-foreground">{dict.sectionTitle}</p>
        {tracked.map((record) => (
          <button
            key={record.transformId}
            type="button"
            className={`w-full rounded-md border p-2 text-left hover:bg-accent ${
              record.transformId === selectedId ? "border-primary bg-accent" : ""
            }`}
            onClick={() => setSelectedId(record.transformId)}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="truncate font-medium">{record.name}</span>
              <div className="flex shrink-0 items-center gap-1">
                {isStale(record) && <Badge variant="outline">{dict.staleBadge}</Badge>}
                <Badge variant={record.status === "succeeded" ? "success" : "destructive"}>
                  {record.status === "succeeded" ? dict.succeeded : dict.failed}
                </Badge>
              </div>
            </div>
            <p className="mt-1 text-[10px] text-muted-foreground">
              {formatTime(record.startedAt)} · {countsLabel(record, dict.countsLabel)}
            </p>
          </button>
        ))}
      </section>

      {active && (
        <section className="space-y-2">
          <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
            <span className="font-mono">
              {dict.nameLabel} {active.name} · {dict.scriptLabel} {active.scriptHash.slice(0, 8)}
            </span>
            {active.kind === "declared" && active.parentRunId ? (
              <Button
                size="sm"
                variant="ghost"
                className="h-6 text-xs"
                disabled={disabled || busy}
                onClick={() => onOpenRun(active.parentRunId!)}
              >
                {dict.openRun}
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="outline"
              className="h-6 text-xs"
              disabled={disabled || busy}
              onClick={() => void retry()}
            >
              <RotateCcw className="h-3 w-3" />
              {dict.retry}
            </Button>
          </div>

          {isStale(active) && (
            <p className="rounded-md border border-dashed bg-muted/40 p-2">
              {dict.staleNotice} {active.scriptHash.slice(0, 8)}
              {dict.staleCurrent} {currentVersions.get(active.name)?.slice(0, 8)}
              {dict.staleSuffix}
            </p>
          )}

          {active.status === "succeeded" ? (
            <>
              {/* Phase selector */}
              <div className="flex gap-1 border-b pb-2">
                <Button
                  size="sm"
                  variant={phase === "review" ? "secondary" : "ghost"}
                  className="h-6 text-xs"
                  disabled={disabled || busy}
                  onClick={() => switchPhase("review")}
                >
                  {dict.phaseReview}
                </Button>
                <Button
                  size="sm"
                  variant={phase === "resolution" ? "secondary" : "ghost"}
                  className="h-6 text-xs"
                  disabled={disabled || busy}
                  onClick={() => switchPhase("resolution")}
                >
                  {dict.phaseResolution}
                </Button>
              </div>

              {/* State filters */}
              <div className="flex flex-wrap gap-1">
                {filters.map((status) => (
                  <Button
                    key={status}
                    size="sm"
                    variant={filter === status ? "secondary" : "ghost"}
                    className="h-6 text-xs"
                    disabled={disabled || busy}
                    onClick={() => setFilter(status)}
                  >
                    {phase === "review"
                      ? reviewStateLabel(labels, status as "pending" | "accepted" | "rejected")
                      : resolutionStateLabel(labels, status as "pending" | "resolved")}
                  </Button>
                ))}
              </div>

              {!preview || rowIds.length === 0 ? (
                <p className="rounded-md border border-dashed p-3 text-muted-foreground">
                  {preview ? `${dict.noRows}` : dict.loading}
                </p>
              ) : (
                <>
                  <div className="max-h-80 overflow-auto rounded-md border">
                    <table className="w-full text-left text-xs">
                      <thead className="sticky top-0 bg-muted text-muted-foreground">
                        <tr>
                          <th className="w-8 px-2 py-1.5">
                            <input
                              type="checkbox"
                              aria-label={dict.selectAllAria}
                              checked={allSelected}
                              disabled={disabled || busy}
                              onChange={() => setSelectedRows(allSelected ? new Set() : new Set(rowIds))}
                            />
                          </th>
                          {preview.headers.map((header) => (
                            <th key={header} className="whitespace-nowrap px-2 py-1.5 font-medium">
                              {header}
                            </th>
                          ))}
                        </tr>
                      </thead>
                      <tbody>
                        {preview.rows.map((row, index) => {
                          const rowId = rowIdIndex >= 0 ? row[rowIdIndex] : String(index);
                          const determination = row[preview.headers.indexOf(DETERMINATION_COLUMN)];
                          return (
                            <tr key={rowId} className="border-t">
                              <td className="px-2 py-1.5">
                                <input
                                  type="checkbox"
                                  aria-label={`${dict.selectRowAria} ${rowId}`}
                                  checked={selectedRows.has(rowId)}
                                  disabled={disabled || busy}
                                  onChange={() => toggleRow(rowId)}
                                />
                              </td>
                              {row.map((cell, cellIndex) => (
                                <td key={cellIndex} className="whitespace-nowrap px-2 py-1.5">
                                  {preview.headers[cellIndex] === STATUS_COLUMN ? (
                                    <Badge variant={cell === "accepted" || cell === "resolved" ? "success" : "outline"}>
                                      {cell}
                                    </Badge>
                                  ) : preview.headers[cellIndex] === DETERMINATION_COLUMN ? (
                                    <Badge variant={determination === "undetermined" ? "destructive" : "outline"}>
                                      {cell}
                                    </Badge>
                                  ) : (
                                    <span className="font-mono">{cell}</span>
                                  )}
                                </td>
                              ))}
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                  {preview.truncated && (
                    <p className="text-[10px] text-muted-foreground">
                      {dict.truncated} {preview.rows.length} {dict.rowsSuffix}
                    </p>
                  )}

                  <Input
                    value={note}
                    placeholder={dict.notePlaceholder}
                    disabled={disabled || busy}
                    onChange={(event) => setNote(event.target.value)}
                  />

                  {/* Action buttons */}
                  <div className="flex flex-wrap items-center gap-1">
                    {phase === "review" ? (
                      <>
                        <Button
                          size="sm"
                          variant="outline"
                          className="h-6 text-xs"
                          disabled={disabled || busy || selectedRows.size === 0}
                          onClick={() => void apply({ review: "accept" } as EntryAction)}
                        >
                          {dict.actionAccept}
                          {selectedRows.size > 0 ? ` ${selectedRows.size}` : ""}
                        </Button>
                        <Button
                          size="sm"
                          variant="outline"
                          className="h-6 text-xs"
                          disabled={disabled || busy || selectedRows.size === 0}
                          onClick={() => void apply({ review: "reject" } as EntryAction)}
                        >
                          {dict.actionReject}
                          {selectedRows.size > 0 ? ` ${selectedRows.size}` : ""}
                        </Button>
                        <Button
                          size="sm"
                          variant="outline"
                          className="h-6 text-xs"
                          disabled={disabled || busy || selectedRows.size === 0}
                          onClick={() => void apply("takeover" as EntryAction)}
                        >
                          {dict.actionTakeover}
                          {selectedRows.size > 0 ? ` ${selectedRows.size}` : ""}
                        </Button>
                      </>
                    ) : (
                      <>
                        <select
                          value={resolveColumn}
                          disabled={disabled || busy}
                          className="h-6 rounded-md border border-input bg-background px-2 text-xs"
                          onChange={(event) => setResolveColumn(event.target.value)}
                        >
                          <option value="">{dict.resolveColumnPlaceholder}</option>
                          {resolvableColumns.map((column) => (
                            <option key={column} value={column}>
                              {column}
                            </option>
                          ))}
                        </select>
                        <Input
                          value={resolveValue}
                          placeholder={dict.resolveValuePlaceholder}
                          disabled={disabled || busy}
                          className="h-6 w-40 text-xs"
                          onChange={(event) => setResolveValue(event.target.value)}
                        />
                        <Button
                          size="sm"
                          variant="outline"
                          className="h-6 text-xs"
                          disabled={
                            disabled || busy || selectedRows.size === 0 || !resolveValue.trim() || !resolveColumn
                          }
                          onClick={() =>
                            void apply({
                              resolution: { resolve: { column: resolveColumn, value: resolveValue.trim() } },
                            } as EntryAction)
                          }
                        >
                          {dict.actionResolve}
                          {selectedRows.size > 0 ? ` ${selectedRows.size}` : ""}
                        </Button>
                      </>
                    )}
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-6 text-xs"
                      disabled={disabled || busy || selectedRows.size === 0}
                      onClick={() => void apply("revert" as EntryAction)}
                    >
                      {dict.actionRevert}
                    </Button>
                  </div>
                </>
              )}
            </>
          ) : (
            <p className="rounded-md border border-dashed p-3 text-muted-foreground">
              {dict.failedNotice}
              {active.errorCode ? `（${active.errorCode}）` : ""}
              {dict.failedNoticeSuffix}
            </p>
          )}
        </section>
      )}
    </div>
  );
}
