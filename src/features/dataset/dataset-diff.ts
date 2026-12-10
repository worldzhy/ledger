import { api } from "@/lib/api";
import type { DatasetRef, DiffAttempt, DiffRecord } from "@/lib/generated";

export async function executeDatasetDiff(
  left: DatasetRef,
  right: DatasetRef,
  keyColumns?: string[],
): Promise<{ attempt: DiffAttempt; diffs: DiffRecord[] }> {
  const attempt = await api.datasetDiff(left, right, keyColumns);
  const diffs = await api.datasetListDiffs();
  return { attempt, diffs };
}
