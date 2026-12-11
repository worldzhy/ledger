import { useCallback, useEffect, useState } from "react";

import { useDictionary } from "@/i18n/locale";
import { executeDatasetDiff } from "@/features/dataset/dataset-diff";
import { api, errorMessage } from "@/lib/api";
import type {
  ArtifactPreview,
  Catalog,
  Connection,
  DiffRecord,
  ExtractionBatchSummary,
  DatasetRef,
  TransformAttempt,
  TransformInput,
  TestOutcome,
} from "@/lib/generated";

export type DataPreview = { key: string; value: ArtifactPreview };

/** Catalog per connection id, lazy-loaded when that connection is expanded. */
type CatalogMap = Record<
  string,
  {
    catalog: Catalog | null;
    batches: ExtractionBatchSummary[];
    loading: boolean;
    loaded: boolean;
    error: string | null;
  }
>;
type TestMap = Record<string, { ok: boolean; detail: string } | undefined>;

/**
 * Async state of the data workbench. Panels keep only transient UI state such
 * as the pending diff selection. Catalogs are cached per connection so the
 * left-side panel can show every connection without forcing a single active one.
 */
export function useDatasetWorkbench(projectDir: string | null) {
  const dict = useDictionary().workbench;
  const [connections, setConnections] = useState<Connection[]>([]);
  const [catalogs, setCatalogs] = useState<CatalogMap>({});
  const [batches, setBatches] = useState<ExtractionBatchSummary[]>([]); // global batches across all connections
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [queryAttempt, setQueryAttempt] = useState<TransformAttempt | null>(null);
  const [preview, setPreview] = useState<DataPreview | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [testResults, setTestResults] = useState<TestMap>({});

  const run = useCallback(async (label: string, action: () => Promise<void>) => {
    setBusy(label);
    setError(null);
    try {
      await action();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    if (!projectDir) {
      setConnections([]);
      setCatalogs({});
      setBatches([]);
      setDiffs([]);
      setQueryAttempt(null);
      setPreview(null);
      setError(null);
      setTestResults({});
      setBusy(null);
      setLoaded(true);
      return;
    }
    void (async () => {
      setBusy(dict.busyLoadingConnections);
      try {
        const [connectionList, diffList] = await Promise.all([api.connections(), api.datasetListDiffs()]);
        if (!cancelled) {
          setConnections(connectionList);
          setDiffs(diffList);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      } finally {
        if (!cancelled) {
          setBusy(null);
          setLoaded(true);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [projectDir]);

  const refreshConnections = useCallback(async () => {
    await run(dict.busyRefreshConnections, async () => {
      const list = await api.connections();
      setConnections(list);
      setCatalogs({});
      setBatches([]);
      setDiffs(await api.datasetListDiffs());
    });
  }, [run]);

  /** Discover catalog + batches for a single connection (lazy, called when user expands it). */
  const discoverOne = useCallback(async (connectionId: string) => {
    setCatalogs((current) => ({
      ...current,
      [connectionId]: { catalog: null, batches: [], loading: true, loaded: false, error: null },
    }));
    try {
      const [nextCatalog, nextBatches] = await Promise.all([
        api.connectionDiscover(connectionId),
        api.connectionListBatches(connectionId),
      ]);
      setCatalogs((current) => ({
        ...current,
        [connectionId]: { catalog: nextCatalog, batches: nextBatches, loading: false, loaded: true, error: null },
      }));
      setBatches((current) => {
        const without = current.filter((b) => b.connectionId !== connectionId);
        return [...without, ...nextBatches];
      });
    } catch (caught) {
      setCatalogs((current) => ({
        ...current,
        [connectionId]: { catalog: null, batches: [], loading: false, loaded: true, error: errorMessage(caught) },
      }));
    }
  }, []);

  const testConnection = useCallback(
    async (connectionId: string) => {
      await run(dict.busyTestConnection, async () => {
        const outcome: TestOutcome = await api.testConnection(connectionId);
        setTestResults((current) => ({
          ...current,
          [connectionId]: outcome.ok
            ? { ok: true, detail: outcome.detail ?? dict.testOk }
            : { ok: false, detail: outcome.detail ?? dict.testFailed },
        }));
      });
    },
    [run],
  );

  const extractOne = useCallback(
    async (connectionId: string, resource: string) => {
      await run(dict.busyExtractResource.replace("{resource}", resource), async () => {
        await api.connectionExtract(connectionId, resource);
        const updated = await api.connectionListBatches(connectionId);
        setCatalogs((current) => {
          const existing = current[connectionId];
          if (!existing) {
            return current;
          }
          return { ...current, [connectionId]: { ...existing, batches: updated } };
        });
        setBatches((current) => {
          const without = current.filter((b) => !(b.connectionId === connectionId && b.resource === resource));
          return [...without, ...updated.filter((b) => b.resource === resource)];
        });
      });
    },
    [run],
  );

  const runQuery = useCallback(
    async (sql: string, inputs: TransformInput[]) => {
      await run(dict.busyRunQuery, async () => {
        const attempt = await api.taskRunManualTransform(sql, inputs);
        setQueryAttempt(attempt);
        if (attempt.record.status === "failed") {
          setPreview(null);
          setError(attempt.message ?? dict.queryFailed.replace("{code}", attempt.record.errorCode ?? "UNKNOWN"));
          return;
        }
        const semanticHash = attempt.record.semanticHash;
        if (!semanticHash) {
          setPreview(null);
          setError(dict.queryMissingHash);
          return;
        }
        const table: DatasetRef = {
          kind: "transformResult",
          transformId: attempt.record.transformId,
          semanticHash,
        };
        setPreview({
          key: `query:${attempt.record.transformId}`,
          value: await api.datasetPreview(table),
        });
      });
    },
    [run],
  );

  const runDiff = useCallback(
    async (left: DatasetRef, right: DatasetRef, keyColumns: string[]) => {
      await run(dict.busyRunDiff, async () => {
        const { attempt, diffs } = await executeDatasetDiff(
          left,
          right,
          keyColumns.length > 0 ? keyColumns : undefined,
        );
        setDiffs(diffs);
        if (attempt.record.status === "failed") {
          setError(attempt.message ?? dict.diffFailed.replace("{code}", attempt.record.errorCode ?? "UNKNOWN"));
        }
      });
    },
    [run],
  );

  const previewDataset = useCallback(
    async (table: DatasetRef) => {
      await run(dict.busyPreviewBatch, async () => {
        setPreview({
          key: `dataset:${JSON.stringify(table)}`,
          value: await api.datasetPreview(table),
        });
      });
    },
    [run],
  );

  const previewTable = useCallback(
    async (batch: ExtractionBatchSummary) => {
      await previewDataset(batch.table);
    },
    [previewDataset],
  );

  const previewDiff = useCallback(
    async (diffId: string) => {
      await run(dict.busyPreviewDiff, async () => {
        setPreview({ key: `diff:${diffId}`, value: await api.datasetPreviewDiff(diffId) });
      });
    },
    [run],
  );

  return {
    connections,
    catalogs,
    batches,
    diffs,
    queryAttempt,
    preview,
    busy,
    error,
    loaded,
    testResults,
    refreshConnections,
    discoverOne,
    testConnection,
    extractOne,
    runQuery,
    runDiff,
    previewDataset,
    previewTable,
    previewDiff,
    clearPreview: () => setPreview(null),
  };
}

export type DatasetWorkbench = ReturnType<typeof useDatasetWorkbench>;
