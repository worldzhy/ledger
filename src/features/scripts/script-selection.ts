import type { DagScriptDto, TaskDto } from "@/lib/bindings";
import type { TransformRecord, TransformScript } from "@/lib/generated";

/** A selected read-only script projection from a definition, DAG or execution. */
export type ScriptSelection =
  | {
      kind: "declared";
      taskId: string;
      taskName: string;
      script: DagScriptDto;
    }
  | {
      kind: "definition";
      script: TransformScript;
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

export function transformScriptSelection(script: TransformScript): ScriptSelection {
  return { kind: "definition", script };
}

export function adhocScriptSelection(record: TransformRecord): ScriptSelection {
  return { kind: "adhoc", record };
}

export function scriptSelectionKey(selection: ScriptSelection): string {
  switch (selection.kind) {
    case "declared":
      return `declared:${selection.taskId}:${selection.script.nodeId}`;
    case "definition":
      return `definition:${selection.script.scriptId}`;
    case "adhoc":
      return `adhoc:${selection.record.transformId}`;
  }
}
