import type { DagScriptDto, TaskDto } from "@/lib/bindings";
import type { TransformRecord } from "@/lib/generated";

/** A selected read-only script projection; no separate script entity is stored. */
export type ScriptSelection =
  | {
      kind: "declared";
      taskId: string;
      taskName: string;
      script: DagScriptDto;
    }
  | {
      kind: "adhoc";
      record: TransformRecord;
    };

export function declaredScriptSelection(task: Pick<TaskDto, "taskId" | "name">, script: DagScriptDto): ScriptSelection {
  return {
    kind: "declared",
    taskId: task.taskId,
    taskName: task.name,
    script,
  };
}

export function adhocScriptSelection(record: TransformRecord): ScriptSelection {
  return { kind: "adhoc", record };
}

export function scriptSelectionKey(selection: ScriptSelection): string {
  return selection.kind === "declared"
    ? `declared:${selection.taskId}:${selection.script.nodeId}`
    : `adhoc:${selection.record.transformId}`;
}
