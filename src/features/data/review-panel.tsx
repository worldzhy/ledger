import { useCallback, useEffect, useMemo, useState } from "react";
import { RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { api, errorMessage } from "@/lib/api";
import type { AnalysisRecord, ArtifactPreview, ReviewStatus } from "@/lib/generated";
import { formatTime, reviewStatusLabel } from "@/lib/labels";

/** Columns the control plane reserves on reviewable results (ADR-016). */
const ROW_ID_COLUMN = "_row_id";
const STATUS_COLUMN = "_review_status";

const FILTERS: ReviewStatus[] = ["pending", "accepted", "rejected", "deferred"];
const ACTIONS: ReviewStatus[] = ["accepted", "rejected", "deferred"];

function countsLabel(record: AnalysisRecord): string {
  const counts = record.reviewCounts;
  if (!counts) {
    return "—";
  }
  return `待 ${counts.pending} · 接受 ${counts.accepted} · 拒绝 ${counts.rejected} · 暂缓 ${counts.deferred}`;
}

/**
 * Review view: a status-filtered view over one analysis result plus row-level
 * write-back (ADR-016 decision four). It is not a queue or a task system.
 */
export function ReviewPanel({
  disabled,
  onOpenRun,
  onRetryAnalysis,
}: {
  disabled: boolean;
  onOpenRun: (runId: string) => void;
  onRetryAnalysis: (analysisId: string) => Promise<void>;
}) {
  const [records, setRecords] = useState<AnalysisRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [filter, setFilter] = useState<ReviewStatus>("pending");
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [selectedRows, setSelectedRows] = useState<Set<string>>(new Set());
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // The list tracks runs of reviewable flows, including failed attempts, so a
  // failure can be retried; only succeeded results carry reviewable rows.
  const tracked = useMemo(() => records.filter((record) => record.flow.requiresReview), [records]);
  const active = tracked.find((record) => record.analysisId === selectedId) ?? null;

  // Impact analysis (ADR-016): the flow's newest run fixes the current version.
  // A record produced by an older script hash predates a rule change, so its
  // review decisions may no longer hold. Nothing is recomputed here.
  const currentVersions = useMemo(() => {
    const latest = new Map<string, AnalysisRecord>();
    for (const record of records) {
      const seen = latest.get(record.flow.name);
      if (!seen || record.startedAt > seen.startedAt) {
        latest.set(record.flow.name, record);
      }
    }
    return new Map([...latest].map(([name, record]) => [name, record.flow.scriptHash]));
  }, [records]);

  function isStale(record: AnalysisRecord): boolean {
    const current = currentVersions.get(record.flow.name);
    return current !== undefined && current !== record.flow.scriptHash;
  }

  const rowIdIndex = preview ? preview.headers.indexOf(ROW_ID_COLUMN) : -1;
  const rowIds = useMemo(() => {
    if (!preview || rowIdIndex < 0) {
      return [];
    }
    return preview.rows.map((row) => row[rowIdIndex]).filter((id) => id.length > 0);
  }, [preview, rowIdIndex]);

  const refresh = useCallback(async () => {
    try {
      setRecords(await api.listAnalyses());
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    setSelectedId((current) =>
      current && tracked.some((record) => record.analysisId === current) ? current : (tracked[0]?.analysisId ?? null),
    );
  }, [tracked]);

  useEffect(() => {
    if (!selectedId) {
      setPreview(null);
      return;
    }
    const selected = records.find((record) => record.analysisId === selectedId);
    if (!selected || selected.status !== "succeeded") {
      setPreview(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const next = await api.previewAnalysis(selectedId, filter, 100);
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
  }, [selectedId, filter, records]);

  async function apply(action: ReviewStatus) {
    if (!selectedId || selectedRows.size === 0) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const updated = await api.reviewAnalysisRows(selectedId, [...selectedRows], action, note.trim() || undefined);
      setRecords((current) => current.map((record) => (record.analysisId === updated.analysisId ? updated : record)));
      setNote("");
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
    const analysisId = active.analysisId;
    setBusy(true);
    setError(null);
    try {
      await onRetryAnalysis(analysisId);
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

  const allSelected = rowIds.length > 0 && rowIds.every((id) => selectedRows.has(id));

  if (tracked.length === 0) {
    return (
      <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
        还没有声明需要复核的分析流程。任务声明“结果需要人工复核”后，运行结果会出现在这里，失败时也可以重试。
      </p>
    );
  }

  return (
    <div className="space-y-3 text-xs">
      {error && <p className="rounded-md border border-destructive/50 p-2 text-destructive">{error}</p>}

      <section className="space-y-1">
        <p className="text-[10px] text-muted-foreground">分析结果</p>
        {tracked.map((record) => (
          <button
            key={record.analysisId}
            type="button"
            className={`w-full rounded-md border p-2 text-left hover:bg-accent ${
              record.analysisId === selectedId ? "border-primary bg-accent" : ""
            }`}
            onClick={() => setSelectedId(record.analysisId)}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="truncate font-medium">{record.flow.name}</span>
              <div className="flex shrink-0 items-center gap-1">
                {isStale(record) && <Badge variant="outline">旧版本</Badge>}
                <Badge variant={record.status === "succeeded" ? "success" : "destructive"}>
                  {record.status === "succeeded" ? "成功" : "失败"}
                </Badge>
              </div>
            </div>
            <p className="mt-1 text-[10px] text-muted-foreground">
              {formatTime(record.startedAt)} · {countsLabel(record)}
            </p>
          </button>
        ))}
      </section>

      {active && (
        <section className="space-y-2">
          <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
            <span className="font-mono">
              流程 {active.flow.name} · 脚本 {active.flow.scriptHash.slice(0, 8)} · 参数{" "}
              {active.flow.paramHash.slice(0, 8)}
            </span>
            {active.runId ? (
              <Button
                size="sm"
                variant="ghost"
                className="h-6 text-xs"
                disabled={disabled || busy}
                onClick={() => onOpenRun(active.runId!)}
              >
                查看产生它的运行记录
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
              重试
            </Button>
          </div>

          {isStale(active) && (
            <p className="rounded-md border border-dashed bg-muted/40 p-2">
              该结果来自流程旧版本（脚本 {active.flow.scriptHash.slice(0, 8)}），当前版本为{" "}
              {currentVersions.get(active.flow.name)?.slice(0, 8)}；既有复核判定可能已失效，可重试生成新结果。
            </p>
          )}

          {active.status === "succeeded" ? (
            <>
              <div className="flex flex-wrap gap-1">
                {FILTERS.map((status) => (
                  <Button
                    key={status}
                    size="sm"
                    variant={filter === status ? "secondary" : "ghost"}
                    className="h-6 text-xs"
                    disabled={disabled || busy}
                    onClick={() => setFilter(status)}
                  >
                    {reviewStatusLabel(status)}
                  </Button>
                ))}
              </div>

              {!preview || rowIds.length === 0 ? (
                <p className="rounded-md border border-dashed p-3 text-muted-foreground">
                  {preview ? `没有${reviewStatusLabel(filter)}的行。` : "正在读取结果…"}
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
                              aria-label="全选"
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
                          const status = row[preview.headers.indexOf(STATUS_COLUMN)] as ReviewStatus;
                          return (
                            <tr key={rowId} className="border-t">
                              <td className="px-2 py-1.5">
                                <input
                                  type="checkbox"
                                  aria-label={`选择行 ${rowId}`}
                                  checked={selectedRows.has(rowId)}
                                  disabled={disabled || busy}
                                  onChange={() => toggleRow(rowId)}
                                />
                              </td>
                              {row.map((cell, cellIndex) => (
                                <td key={cellIndex} className="whitespace-nowrap px-2 py-1.5">
                                  {preview.headers[cellIndex] === STATUS_COLUMN ? (
                                    <Badge variant={status === "accepted" ? "success" : "outline"}>
                                      {reviewStatusLabel(status)}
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
                    <p className="text-[10px] text-muted-foreground">只显示前 {preview.rows.length} 行。</p>
                  )}

                  <Input
                    value={note}
                    placeholder="复核备注（可选）"
                    disabled={disabled || busy}
                    onChange={(event) => setNote(event.target.value)}
                  />
                  <div className="flex items-center gap-1">
                    {ACTIONS.map((action) => (
                      <Button
                        key={action}
                        size="sm"
                        variant="outline"
                        className="h-6 text-xs"
                        disabled={disabled || busy || selectedRows.size === 0}
                        onClick={() => void apply(action)}
                      >
                        {reviewStatusLabel(action)}
                        {selectedRows.size > 0 ? ` ${selectedRows.size} 行` : ""}
                      </Button>
                    ))}
                  </div>
                </>
              )}
            </>
          ) : (
            <p className="rounded-md border border-dashed p-3 text-muted-foreground">
              本次运行失败{active.errorCode ? `（${active.errorCode}）` : ""}，没有可复核的结果。修复后可以重试。
            </p>
          )}
        </section>
      )}
    </div>
  );
}
