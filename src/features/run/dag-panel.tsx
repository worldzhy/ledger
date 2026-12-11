import { useState } from "react";
import { Loader2, Play, SkipForward } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { DagGraphDto, TaskRunDto } from "@/lib/bindings";

import { DagGraph } from "./dag-graph";

export function DagPanel({
  taskId,
  graph,
  disabled,
  confirmationRequired,
  onConfirmDag,
  onRunStarted,
}: {
  taskId: string;
  graph: DagGraphDto | null;
  disabled: boolean;
  confirmationRequired: boolean;
  onConfirmDag: () => Promise<void>;
  onRunStarted: (run: TaskRunDto) => void;
}) {
  const dict = useDictionary().inspector;
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function start(mode: "full" | "stepwise") {
    setBusy(mode);
    setError(null);
    try {
      onRunStarted(await api.taskRunStart(taskId, mode));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  async function confirmDag() {
    setBusy("confirm");
    setError(null);
    try {
      await onConfirmDag();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="space-y-3 rounded-lg border bg-card/40 p-3">
      {!graph || graph.nodes.length === 0 ? (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">{dict.dagNoGraph}</p>
      ) : (
        <>
          {confirmationRequired && (
            <div className="space-y-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-xs">
              <p className="text-amber-700 dark:text-amber-400">{dict.taskDagConfirmationRequired}</p>
              <Button
                size="sm"
                variant="outline"
                className="h-7 gap-1.5 px-2.5 text-xs"
                disabled={disabled || busy !== null}
                onClick={() => void confirmDag()}
              >
                {busy === "confirm" && <Loader2 className="size-3.5 animate-spin" />}
                {busy === "confirm" ? dict.taskDagConfirming : dict.taskDagConfirm}
              </Button>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="sm"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={disabled || confirmationRequired || busy !== null}
              onClick={() => void start("full")}
            >
              {busy === "full" ? <Loader2 className="size-3.5 animate-spin" /> : <Play className="size-3.5" />}
              {dict.dagRunFull}
            </Button>
            <Button
              size="sm"
              variant="outline"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={disabled || confirmationRequired || busy !== null}
              onClick={() => void start("stepwise")}
            >
              {busy === "stepwise" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : (
                <SkipForward className="size-3.5" />
              )}
              {dict.dagRunStep}
            </Button>
          </div>

          <DagGraph graph={graph} graphKey={taskId} selectionResetKey={taskId} showNodeStatus={false} />
        </>
      )}

      {error && <ErrorNotice message={error} onDismiss={() => setError(null)} />}
    </div>
  );
}
