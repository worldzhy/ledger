import { useCallback, useEffect, useState } from "react";

import { api } from "@/lib/api";
import type {
  ArtifactPreview,
  Catalog,
  ConnectionProfile,
  DiffRecord,
  ExtractionBatchSummary,
  QueryAttempt,
  QueryInput,
  TableRef,
} from "@/lib/generated";

export type DataPreview = { key: string; value: ArtifactPreview };

/**
 * Async state of the data workbench. Panels keep only transient UI state such
 * as the pending diff selection.
 */
export function useDataWorkbench() {
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [selectedConnectionId, setSelectedConnectionId] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [selectedResource, setSelectedResource] = useState<string | null>(null);
  const [batches, setBatches] = useState<ExtractionBatchSummary[]>([]);
  const [diffs, setDiffs] = useState<DiffRecord[]>([]);
  const [queryAttempt, setQueryAttempt] = useState<QueryAttempt | null>(null);
  const [preview, setPreview] = useState<DataPreview | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const run = useCallback(async (label: string, action: () => Promise<void>) => {
    setBusy(label);
    setError(null);
    try {
      await action();
    } catch (caught) {
      setError(String(caught));
    } finally {
      setBusy(null);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      setBusy("正在读取连接");
      try {
        const [connectionList, diffList] = await Promise.all([api.connections(), api.dataDiffs()]);
        if (!cancelled) {
          setConnections(connectionList);
          setDiffs(diffList);
          setSelectedConnectionId((current) => current ?? connectionList[0]?.id ?? null);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(String(caught));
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
  }, []);

  useEffect(() => {
    if (!selectedConnectionId) {
      setCatalog(null);
      setSelectedResource(null);
      setBatches([]);
      return;
    }
    let cancelled = false;
    void (async () => {
      setBusy("正在读取目录");
      setError(null);
      try {
        const [nextCatalog, nextBatches] = await Promise.all([
          api.dataCatalog(selectedConnectionId),
          api.dataBatches(selectedConnectionId),
        ]);
        if (!cancelled) {
          setCatalog(nextCatalog);
          setBatches(nextBatches);
        }
      } catch (caught) {
        if (!cancelled) {
          setError(String(caught));
        }
      } finally {
        if (!cancelled) {
          setBusy(null);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [selectedConnectionId]);

  const selectConnection = useCallback((connectionId: string | null) => {
    setSelectedConnectionId(connectionId);
    setPreview(null);
  }, []);

  const refreshConnections = useCallback(async () => {
    await run("正在刷新连接", async () => {
      const list = await api.connections();
      setConnections(list);
      setSelectedConnectionId((current) =>
        current && list.some((connection) => connection.id === current) ? current : (list[0]?.id ?? null),
      );
      setDiffs(await api.dataDiffs());
    });
  }, [run]);

  const discover = useCallback(async () => {
    if (!selectedConnectionId) {
      return;
    }
    const connectionId = selectedConnectionId;
    await run("正在发现资源", async () => {
      setCatalog(await api.dataDiscover(connectionId));
      setBatches(await api.dataBatches(connectionId));
      setSelectedResource(null);
    });
  }, [run, selectedConnectionId]);

  const selectResource = useCallback(
    async (resource: string | null) => {
      if (!selectedConnectionId) {
        return;
      }
      setSelectedResource(resource);
      setPreview(null);
      await run("正在读取批次", async () => {
        setBatches(await api.dataBatches(selectedConnectionId, resource ?? undefined));
      });
    },
    [run, selectedConnectionId],
  );

  const extract = useCallback(async () => {
    if (!selectedConnectionId || !selectedResource) {
      return;
    }
    const connectionId = selectedConnectionId;
    const resource = selectedResource;
    await run(`正在抽取 ${resource}`, async () => {
      await api.dataExtract(connectionId, resource);
      setBatches(await api.dataBatches(connectionId, resource));
    });
  }, [run, selectedConnectionId, selectedResource]);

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

  const deleteBatch = useCallback(
    async (batch: ExtractionBatchSummary) => {
      if (!selectedConnectionId) {
        return;
      }
      await run("正在删除批次", async () => {
        setBatches(await api.dataDeleteBatch(selectedConnectionId, batch.resource, batch.extractionId));
        setPreview((current) => (current?.key === `batch:${batch.extractionId}` ? null : current));
      });
    },
    [run, selectedConnectionId],
  );

  const deleteDiff = useCallback(
    async (diffId: string) => {
      await run("正在删除对比", async () => {
        setDiffs(await api.dataDeleteDiff(diffId));
        setPreview((current) => (current?.key === `diff:${diffId}` ? null : current));
      });
    },
    [run],
  );

  return {
    connections,
    selectedConnectionId,
    catalog,
    selectedResource,
    batches,
    diffs,
    queryAttempt,
    preview,
    busy,
    error,
    loaded,
    selectConnection,
    refreshConnections,
    discover,
    selectResource,
    extract,
    runQuery,
    runDiff,
    previewTable,
    previewDiff,
    deleteBatch,
    deleteDiff,
    closePreview: () => setPreview(null),
  };
}
