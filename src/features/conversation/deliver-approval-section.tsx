import { useEffect, useRef, useState } from "react";
import { FlaskConical, Loader2, PencilLine, Rows3, ShieldAlert, ShieldCheck, Target } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { DeliverColumnMap, DeliverPlan, RowImpact, Catalog, ColumnSchema, DataSetRef, WriteStrategy } from "@/lib/generated";

/**
 * Lifecycle of the dry-run preview block on an apply approval card
 * (ADR-019 decision four, FR-3 / FR-4 / AC-2 / AC-6).
 *
 * - `empty`: no dry-run has run yet; the approve action is blocked.
 * - `stable`: the preview N matches the last re-run M (green); approve allowed.
 * - `stale`: the plan was edited after the preview; the prior N is voided and
 *   the approve action is blocked until a re-run lands.
 * - `blocked`: the re-run M diverged from the approved N (red); approve blocked.
 */
export type PreviewState =
  | { kind: "empty" }
  | { kind: "stable"; approvedRows: number; breakdown: RowBreakdown }
  | { kind: "stale"; priorRows: number | null }
  | {
      kind: "blocked";
      approvedRows: number;
      rerunRows: number;
      approvedBreakdown: RowBreakdown;
      rerunBreakdown: RowBreakdown;
    };

/**
 * Optional per-operation row counts the dry-run reported. Fields are `null`
 * when the strategy cannot split insert from update (upsert classes); the UI
 * hides those rows instead of showing a fake zero.
 */
export type RowBreakdown = {
  inserted: number | null;
  updated: number | null;
  deleted: number | null;
};

export type RerunOutcome =
  | { drifted: false; affectedRows: number; breakdown: RowBreakdown; backupId: string | null; takenAt: string }
  | {
      drifted: true;
      approvedRows: number;
      rerunRows: number;
      approvedBreakdown: RowBreakdown;
      rerunBreakdown: RowBreakdown;
    };

/**
 * Constrainted editor + resident preview block for a `data.deliver` dry-run
 * approval. Column dropdowns are fed by the target table's real schema from a
 * `dataDiscover` catalog; the draft plan edits in place, and any edit voids the
 * prior preview until a re-run lands.
 *
 * This milestone renders the state machine only: the re-run button produces a
 * local outcome via `rerunPreview`; the control plane wires the real dry-run
 * in Task 3/4.
 */
export function DeliverApprovalSection({
  plan,
  source,
  taskRunId,
  catalog,
  catalogLoading,
  catalogError,
  onRerunPreview,
  onEditedPlan,
  onApproveableChange,
  onPersistPending,
}: {
  plan: DeliverPlan;
  /** The source batch the plan writes back from; required to re-run dry-run. */
  source: DataSetRef | null;
  /**
   * The task_run id the dry-run persisted in ledger.db (ADR-029 2026-12-01).
   * The approval card passes it back on approve so execute can replay the
   * same row. `null` when the agent has not yet run dry-run.
   */
  taskRunId: string | null;
  /** Catalog for the plan's connection, used to resolve the target table columns. */
  catalog: Catalog | null;
  catalogLoading: boolean;
  catalogError: string | null;
  /** Produces the re-run outcome; defaults to the real dry-run API when not provided. */
  onRerunPreview?: (currentApproved: number | null, approvedBreakdown: RowBreakdown | null) => Promise<RerunOutcome>;
  /** Fired whenever the edited plan diverges from the original draft. */
  onEditedPlan?: (edited: DeliverPlan) => void;
  /** Reports whether the preview currently allows the approve action. */
  onApproveableChange?: (approveable: boolean) => void;
  /**
   * Injects the persist-to-pending call (R10-01). When omitted the section
   * auto-persists via the real `data_deliver_approve` API whenever a stable
   * re-run lands — the execute path reads that pending snapshot, so the
   * edited plan + approved M must reach it before the user clicks approve.
   */
  onPersistPending?: (editedPlan: DeliverPlan, approvedPreview: RowImpact) => Promise<void>;
}) {
  const dict = useDictionary().conversation.approval.apply;

  const [strategy, setStrategy] = useState<WriteStrategy>(plan.strategy);
  const [matchKeys, setMatchKeys] = useState<string[]>(plan.matchKeys);
  const [columnMap, setColumnMap] = useState<DeliverColumnMap[]>(plan.columnMap);
  const [preview, setPreview] = useState<PreviewState>({ kind: "empty" });
  const [rerunning, setRerunning] = useState(false);
  const [rerunError, setRerunError] = useState<string | null>(null);
  // R10-08: epoch token to drop stale rerun resolutions that land after the
  // user edited the plan (which would clobber "stale" back to "stable").
  const rerunEpoch = useRef(0);
  // R10-12: ref-based guard so double-clicks within the same frame (before
  // `disabled={rerunning}` re-renders) do not fire two requests.
  const rerunningRef = useRef(false);
  // R13-P2-02: tracks the affected rows of the current stable preview so a
  // late persist failure can tell whether the stable it would roll back
  // still belongs to its own rerun or was already superseded by a later one.
  const stableRowsRef = useRef<number | null>(null);

  const targetResource = catalog?.resources.find((resource) => resource.resource === plan.targetTable);
  const targetColumns: ColumnSchema[] = targetResource?.schema ?? [];
  const targetColumnNames = targetColumns.map((column) => column.name);

  const editedPlan: DeliverPlan = {
    ...plan,
    strategy,
    matchKeys,
    columnMap,
  };

  // The approve action is allowed only while the preview is stable (AC-2).
  useEffect(() => {
    onApproveableChange?.(preview.kind === "stable");
  }, [preview.kind, onApproveableChange]);

  function editStrategy(value: WriteStrategy) {
    setStrategy(value);
    invalidatePreview();
  }

  function editMatchKey(index: number, value: string) {
    const next = matchKeys.slice();
    next[index] = value;
    setMatchKeys(next);
    invalidatePreview();
  }

  function editColumnTarget(index: number, value: string) {
    const next = columnMap.slice();
    next[index] = { ...next[index]!, target: value };
    setColumnMap(next);
    invalidatePreview();
  }

  function invalidatePreview() {
    rerunEpoch.current += 1; // R10-08: invalidate any in-flight rerun.
    stableRowsRef.current = null;
    setPreview((current) => {
      if (current.kind === "stable" || current.kind === "blocked") {
        return { kind: "stale", priorRows: current.approvedRows };
      }
      if (current.kind === "stale") {
        return current;
      }
      return { kind: "stale", priorRows: null };
    });
    onEditedPlan?.(editedPlan);
  }

  async function rerun() {
    if (!source) {
      setRerunError("source batch missing; cannot re-run dry-run");
      return;
    }
    // R10-12: bail out immediately if a rerun is already in flight — this
    // guards double-clicks in the same frame before `setRerunning(true)`
    // triggers a re-render that flips `disabled`.
    if (rerunningRef.current) {
      return;
    }
    rerunningRef.current = true;
    const epoch = rerunEpoch.current; // R10-08: capture this rerun's token.
    setRerunning(true);
    setRerunError(null);
    const approved = preview.kind === "stable" || preview.kind === "blocked" ? preview.approvedRows : null;
    const approvedBreakdown =
      preview.kind === "stable" ? preview.breakdown : preview.kind === "blocked" ? preview.approvedBreakdown : null;
    try {
      const outcome = onRerunPreview
        ? await onRerunPreview(approved, approvedBreakdown)
        : await realRerun(source, editedPlan, approved, approvedBreakdown);
      // R10-08: drop resolutions that landed after a plan edit invalidated this rerun.
      if (epoch !== rerunEpoch.current) {
        return;
      }
      if (outcome.drifted) {
        setPreview({
          kind: "blocked",
          approvedRows: outcome.approvedRows,
          rerunRows: outcome.rerunRows,
          approvedBreakdown: outcome.approvedBreakdown,
          rerunBreakdown: outcome.rerunBreakdown,
        });
      } else {
        stableRowsRef.current = outcome.affectedRows;
        setPreview({ kind: "stable", approvedRows: outcome.affectedRows, breakdown: outcome.breakdown });
        // R11-02: persist the edited plan + approved M to the pending snapshot
        // so the execute path picks them up instead of the agent's original
        // draft. On failure, roll the preview back to stale and surface the
        // error — silent swallowing would let execute run against a stale
        // pending snapshot (same-source N/M compare makes drift invisible).
        const persistPreview: RowImpact = {
          affectedRows: outcome.affectedRows,
          insertedRows: outcome.breakdown.inserted,
          updatedRows: outcome.breakdown.updated,
          deletedRows: outcome.breakdown.deleted,
          backupId: outcome.backupId,
          takenAt: outcome.takenAt,
        };
        const persist = onPersistPending
          ? onPersistPending(editedPlan, persistPreview)
          : source && taskRunId
            ? api.dataDeliverApprove(taskRunId, source, editedPlan, persistPreview)
            : Promise.reject(new Error("source batch or task_run id missing; cannot persist pending"));
        persist
          .catch((persistError) => {
            // R12-02: drop late persist failures from a superseded rerun.
            if (epoch !== rerunEpoch.current) {
              return;
            }
            // R13-P2-02: consecutive reruns without an edit share an epoch.
            // Only roll back if the current stable still shows THIS rerun's
            // affected rows; a later rerun#2 landing different rows means the
            // stable was already superseded and this failure is stale.
            if (stableRowsRef.current !== outcome.affectedRows) {
              return;
            }
            stableRowsRef.current = null;
            setRerunError(`Failed to persist approval snapshot: ${commandError(persistError).message}`);
            setPreview((current) =>
              current.kind === "stable"
                ? { kind: "stale", priorRows: current.approvedRows }
                : current,
            );
          });
      }
    } catch (caught) {
      setRerunError(commandError(caught).message);
    } finally {
      rerunningRef.current = false;
      setRerunning(false);
    }
  }

  const previewBlock = renderPreviewBlock(dict, preview, rerunning, rerun, rerunError);

  return (
    <div className="mt-3 space-y-3 rounded-md border border-border bg-background/40 p-3">
      <div className="flex items-center gap-2 text-xs font-medium text-foreground">
        <PencilLine className="size-3.5" />
        <span>{dict.planTitle}</span>
        <Badge variant="outline" className="font-mono">
          {plan.targetTable}
        </Badge>
      </div>

      <div className="space-y-1.5">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <Target className="size-3.5" />
          <span>{dict.strategyLabel}</span>
        </div>
        <select
          aria-label={dict.strategyAria}
          className="h-8 w-full rounded-md border border-input bg-background px-2 text-xs"
          value={strategy}
          onChange={(event) => editStrategy(event.target.value as WriteStrategy)}
        >
          {STRATEGY_OPTIONS.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
        <p className="text-xs text-muted-foreground">{STRATEGY_DESCRIPTIONS[strategy]}</p>
      </div>

      <div className="space-y-1.5">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <Rows3 className="size-3.5" />
          <span>{dict.matchKeysLabel}</span>
        </div>
        {targetColumnNames.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {catalogLoading ? dict.discoveringColumns : catalogError ? dict.columnsUnavailable : dict.matchKeysEmpty}
          </p>
        ) : (
          matchKeys.map((key, index) => (
            <select
              key={index}
              aria-label={dict.sourceColumnAria}
              className="h-8 w-full rounded-md border border-input bg-background px-2 font-mono text-xs"
              value={key}
              onChange={(event) => editMatchKey(index, event.target.value)}
            >
              {targetColumnNames.map((name) => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))}
            </select>
          ))
        )}
        {matchKeys.length === 0 && <p className="text-xs text-muted-foreground">{dict.matchKeysEmpty}</p>}
      </div>

      <div className="space-y-1.5">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <Rows3 className="size-3.5" />
          <span>{dict.columnMapLabel}</span>
        </div>
        {columnMap.length === 0 ? (
          <p className="text-xs text-muted-foreground">{dict.columnMapEmpty}</p>
        ) : (
          columnMap.map((mapping, index) => (
            <div key={index} className="flex items-center gap-2">
              <span className="w-2/5 truncate font-mono text-xs text-muted-foreground" title={mapping.source}>
                {mapping.source}
              </span>
              <span className="text-xs text-muted-foreground">→</span>
              <select
                aria-label={dict.targetColumnAria}
                className="h-8 flex-1 rounded-md border border-input bg-background px-2 font-mono text-xs"
                value={mapping.target}
                onChange={(event) => editColumnTarget(index, event.target.value)}
              >
                {targetColumnNames.length === 0 ? (
                  <option value={mapping.target}>{mapping.target}</option>
                ) : (
                  targetColumnNames.map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))
                )}
              </select>
            </div>
          ))
        )}
      </div>

      {previewBlock}
    </div>
  );
}

function renderPreviewBlock(
  dict: ReturnType<typeof useDictionary>["conversation"]["approval"]["apply"],
  preview: PreviewState,
  rerunning: boolean,
  onRerun: () => void,
  rerunError: string | null,
) {
  const { surface, Icon, message } = previewAppearance(dict, preview);
  const breakdownRows =
    preview.kind === "stable"
      ? renderBreakdownRows(dict, preview.breakdown)
      : preview.kind === "blocked"
        ? renderDriftBreakdownRows(dict, preview.approvedBreakdown, preview.rerunBreakdown)
        : null;
  // ADR-019 (2026-11-30): the first dry-run is user-triggered after mapping
  // verification, so the button reads "Preview" on the empty state and
  // "Re-run" afterwards.
  const isFirstPreview = preview.kind === "empty";
  const buttonLabel = isFirstPreview ? dict.preview : dict.rerun;
  const buttonAria = isFirstPreview ? dict.previewAria : dict.rerunAria;
  return (
    <div className={`space-y-2 rounded-md border p-2.5 text-xs ${surface}`} data-testid="deliver-preview">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium">
          {rerunning ? <Loader2 className="size-3.5 animate-spin" /> : <Icon className="size-3.5" />}
          <span>{dict.previewTitle}</span>
        </div>
        <Button
          size="sm"
          variant="outline"
          data-testid="deliver-rerun"
          aria-label={buttonAria}
          disabled={rerunning}
          onClick={onRerun}
        >
          {rerunning ? <Loader2 className="size-3 animate-spin" /> : <FlaskConical className="size-3" />}
          {buttonLabel}
        </Button>
      </div>
      <p>{message}</p>
      {rerunError && <p className="text-destructive">{rerunError}</p>}
      {breakdownRows}
    </div>
  );
}

/**
 * Renders only the operation rows the dry-run reported as computable. Upsert
 * strategies leave `inserted`/`updated` null; those rows are omitted rather
 * than shown as zero (ADR-022).
 */
function renderBreakdownRows(
  dict: ReturnType<typeof useDictionary>["conversation"]["approval"]["apply"],
  breakdown: RowBreakdown,
) {
  const rows: { label: string; value: number | null }[] = [
    { label: dict.insertedLabel, value: breakdown.inserted },
    { label: dict.updatedLabel, value: breakdown.updated },
    { label: dict.deletedLabel, value: breakdown.deleted },
  ];
  return (
    <dl className="space-y-1 border-t border-border/60 pt-1.5">
      {rows
        .filter((row) => row.value !== null)
        .map((row) => (
          <div key={row.label} className="flex items-center justify-between">
            <dt className="text-muted-foreground">{row.label}</dt>
            <dd className="font-mono">{row.value}</dd>
          </div>
        ))}
    </dl>
  );
}

/**
 * Renders approved vs rerun breakdown side-by-side; the row is highlighted
 * when the two sides disagree — this is what the second gate compares.
 */
function renderDriftBreakdownRows(
  dict: ReturnType<typeof useDictionary>["conversation"]["approval"]["apply"],
  approved: RowBreakdown,
  rerun: RowBreakdown,
) {
  const rows: { label: string; a: number | null; b: number | null }[] = [
    { label: dict.insertedLabel, a: approved.inserted, b: rerun.inserted },
    { label: dict.updatedLabel, a: approved.updated, b: rerun.updated },
    { label: dict.deletedLabel, a: approved.deleted, b: rerun.deleted },
  ];
  return (
    <dl className="space-y-1 border-t border-border/60 pt-1.5">
      {rows
        .filter((row) => row.a !== null || row.b !== null)
        .map((row) => {
          const drifted = row.a !== row.b;
          return (
            <div key={row.label} className="flex items-center justify-between">
              <dt className={drifted ? "font-medium text-destructive" : "text-muted-foreground"}>{row.label}</dt>
              <dd className="font-mono">
                <span className={drifted ? "text-destructive" : "text-muted-foreground"}>{row.a ?? "–"}</span>
                <span className="mx-1 text-muted-foreground">→</span>
                <span className={drifted ? "text-destructive" : ""}>{row.b ?? "–"}</span>
              </dd>
            </div>
          );
        })}
    </dl>
  );
}

function previewAppearance(
  dict: ReturnType<typeof useDictionary>["conversation"]["approval"]["apply"],
  preview: PreviewState,
): { surface: string; Icon: typeof ShieldCheck; message: string } {
  switch (preview.kind) {
    case "empty":
      return {
        surface: "border-border bg-muted/30 text-muted-foreground",
        Icon: FlaskConical,
        message: dict.previewEmpty,
      };
    case "stable":
      return {
        surface: "border-success/50 bg-success/10 text-foreground",
        Icon: ShieldCheck,
        message: `${dict.previewOk}：${preview.approvedRows} ${dict.affectedRowsUnit}`,
      };
    case "stale":
      return {
        surface: "border-border bg-muted/40 text-muted-foreground",
        Icon: PencilLine,
        message: dict.previewStale,
      };
    case "blocked":
      return {
        surface: "border-destructive/50 bg-destructive/10 text-foreground",
        Icon: ShieldAlert,
        message: `${dict.previewBlocked}${dict.driftSuffix}`,
      };
  }
}

/**
 * Calls the control-plane dry-run re-run command and maps the response onto
 * the state-machine outcome. The first run (no approved N yet) is treated as
 * stable; subsequent runs compare the breakdown field-by-field (ADR-019
 * decision four, second gate) and report drift when any computed field
 * diverges.
 */
async function realRerun(
  source: DataSetRef,
  plan: DeliverPlan,
  approvedRows: number | null,
  approvedBreakdown: RowBreakdown | null,
): Promise<RerunOutcome> {
  const preview = await api.dataDeliverDryRunRerun(source, plan);
  const breakdown: RowBreakdown = {
    inserted: preview.insertedRows ?? null,
    updated: preview.updatedRows ?? null,
    deleted: preview.deletedRows ?? null,
  };
  // First dry-run: nothing to compare against; accept as stable.
  if (approvedRows === null || approvedBreakdown === null) {
    return {
      drifted: false,
      affectedRows: preview.affectedRows,
      breakdown,
      backupId: preview.backupId ?? null,
      takenAt: preview.takenAt,
    };
  }
  // Second gate: every computable field must agree (ADR-019 decision four).
  const drifted =
    approvedBreakdown.inserted !== breakdown.inserted ||
    approvedBreakdown.updated !== breakdown.updated ||
    approvedBreakdown.deleted !== breakdown.deleted;
  if (drifted) {
    return {
      drifted: true,
      approvedRows,
      rerunRows: preview.affectedRows,
      approvedBreakdown,
      rerunBreakdown: breakdown,
    };
  }
  return {
    drifted: false,
    affectedRows: preview.affectedRows,
    breakdown,
    backupId: preview.backupId ?? null,
    takenAt: preview.takenAt,
  };
}

const STRATEGY_OPTIONS: { value: WriteStrategy; label: string }[] = [
  { value: "insertListed", label: "只新增这些行" },
  { value: "insertAndDeleteNotListed", label: "新增这些行，同时删除不在名单里的行" },
  { value: "updateListed", label: "只更新这些行" },
  { value: "updateAndDeleteNotListed", label: "更新这些行，同时删除不在名单里的行" },
  { value: "upsertListed", label: "存在就更新、不存在就新增" },
  { value: "upsertAndDeleteNotListed", label: "这是最终状态：该加的加、该改的改、该删的删" },
  { value: "deleteListed", label: "只删除名单里的行" },
  { value: "deleteAll", label: "清空整张表" },
];

const STRATEGY_DESCRIPTIONS: Record<WriteStrategy, string> = {
  insertListed: "把批次里的行插入目标表，已有的行不动。",
  insertAndDeleteNotListed: "插入批次行，同时删除目标表里不在名单中的行。",
  updateListed: "只更新目标表里匹配批次主键的行，其他行不动。",
  updateAndDeleteNotListed: "更新匹配行，同时删除目标表里不在名单中的行。",
  upsertListed: "批次行存在就更新、不存在就插入，其他行不动。",
  upsertAndDeleteNotListed: "批次就是目标表的最终状态，自动算出要新增、更新、删除哪些行。",
  deleteListed: "删除目标表里匹配批次主键的行，其他行不动。",
  deleteAll: "删除目标表的全部行（批次内容不读取）。",
};

/** Resolves the target table columns on mount so the dropdowns have real options. */
export function useTargetColumns(plan: DeliverPlan | null, load: () => Promise<Catalog | null>) {
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!plan) {
      setCatalog(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    load()
      .then((value) => {
        if (!cancelled) setCatalog(value);
      })
      .catch(() => {
        if (!cancelled) setError("catalog unavailable");
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [plan?.connectionId, plan?.targetTable]);

  return { catalog, loading, error };
}
