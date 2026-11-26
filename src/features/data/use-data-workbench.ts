import { useCallback, useEffect, useState } from "react";

import { api, errorMessage, type SessionRef } from "@/lib/api";
import type {
  ArtifactPreview,
  Catalog,
  Connection,
  DiffRecord,
  ExtractionBatchSummary,
  QueryAttempt,
  QueryInput,
  TableRef,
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
export function useDataWorkbench(scopeRef?: SessionRef) {
  const [connections, setConnections] = useState<Connection[]>([]);
  const [catalogs, setCatalogs] = useState<CatalogMap>({});
  const [batches, setBatches] = useState<ExtractionBatchSummary[]>([]); // global batches across all connections
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [queryAttempt, setQueryAttempt] = useState<QueryAttempt | null>(null);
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

  const scopeArgs = scopeRef ? { scope: scopeRef.scope, sessionId: scopeRef.sessionId } : undefined;

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      setBusy("正在读取连接");
      try {
        const [connectionList, diffList] = await Promise.all([api.connections(scopeArgs), api.dataDiffs()]);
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
  }, [scopeRef?.scope, scopeRef?.sessionId]);

  const refreshConnections = useCallback(async () => {
    await run("正在刷新连接", async () => {
      const list = await api.connections(scopeArgs);
      setConnections(list);
      setCatalogs({});
      setBatches([]);
      setDiffs(await api.dataDiffs());
    });
  }, [run, scopeArgs]);

  /** Discover catalog + batches for a single connection (lazy, called when user expands it). */
  const discoverOne = useCallback(async (connectionId: string) => {
    setCatalogs((current) => ({
      ...current,
      [connectionId]: { catalog: null, batches: [], loading: true, loaded: false, error: null },
    }));
    try {
      const [nextCatalog, nextBatches] = await Promise.all([
        api.dataDiscover(connectionId),
        api.dataBatches(connectionId),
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
      await run("正在测试连接", async () => {
        const outcome: TestOutcome = await api.testConnection(connectionId, scopeArgs);
        setTestResults((current) => ({
          ...current,
          [connectionId]: outcome.ok
            ? { ok: true, detail: outcome.detail ?? "连接正常" }
            : { ok: false, detail: outcome.detail ?? "连接失败" },
        }));
      });
    },
    [run, scopeArgs],
  );

  const extractOne = useCallback(
    async (connectionId: string, resource: string) => {
      await run(`正在抽取 ${resource}`, async () => {
        await api.dataExtract(connectionId, resource);
        const updated = await api.dataBatches(connectionId);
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
    async (sql: string, inputs: QueryInput[]) => {
      await run("正在运行本地查询", async () => {
        const attempt = await api.dataQuery(sql, inputs);
        setQueryAttempt(attempt);
        if (attempt.record.status === "failed") {
          setPreview(null);
          setError(attempt.message ?? `查询未成功：${attempt.record.errorCode ?? "UNKNOWN"}`);
          return;
        }
        const resultHash = attempt.record.resultHash;
        if (!resultHash) {
          setPreview(null);
          setError("查询成功记录缺少结果哈希。");
          return;
        }
        const table: TableRef = {
          kind: "queryResult",
          queryId: attempt.record.queryId,
          sha256: resultHash,
        };
        setPreview({
          key: `query:${attempt.record.queryId}`,
          value: await api.dataPreview(table),
        });
      });
    },
    [run],
  );

  const runDiff = useCallback(
    async (left: TableRef, right: TableRef, keyColumns: string[]) => {
      await run("正在对比数据", async () => {
        const attempt = await api.dataDiff(left, right, keyColumns.length > 0 ? keyColumns : undefined);
        setDiffs(await api.dataDiffs());
        if (attempt.record.status === "failed") {
          setError(attempt.message ?? `对比未成功：${attempt.record.errorCode ?? "UNKNOWN"}`);
        }
      });
    },
    [run],
  );

  const previewTable = useCallback(
    async (batch: ExtractionBatchSummary) => {
      await run("正在读取批次预览", async () => {
        setPreview({
          key: `batch:${batch.extractionId}`,
          value: await api.dataPreview(batch.table),
        });
      });
    },
    [run],
  );

  const previewDiff = useCallback(
    async (diffId: string) => {
      await run("正在读取对比结果", async () => {
        setPreview({ key: `diff:${diffId}`, value: await api.dataPreviewDiff(diffId) });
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
    previewTable,
    previewDiff,
    closePreview: () => setPreview(null),
  };
}

export type DataWorkbench = ReturnType<typeof useDataWorkbench>;
