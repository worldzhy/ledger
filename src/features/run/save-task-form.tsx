import { useMemo, useState } from "react";
import { Save } from "lucide-react";

import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";
import type { Artifact, RepeatableTask, RunRecord, TaskAnalysisSpec } from "@/lib/generated";

/** Analysis declaration inferred from the artifacts and command of one run. */
function analysisDefaults(run: RunRecord) {
  const find = (pattern: RegExp) => run.artifacts.find((item) => pattern.test(item.path))?.path ?? "";
  const firstTable = run.artifacts.find((item: Artifact) => /\.(parquet|csv)$/i.test(item.path))?.path;
  const result = find(/result[^/]*\.(parquet|csv)$/i) || firstTable || "";
  const evidence = find(/evidence[^/]*\.(parquet|csv)$/i);
  const inputs = find(/inputs?[^/]*\.json$/i);
  const implementation = run.command.match(/[\w./-]+\.(?:py|r|sh|ipynb|js|ts)/i)?.[0] ?? "";
  return { result, evidence, inputs, implementation, declare: result.length > 0 };
}

/**
 * Freezes a successful run into a repeatable task, optionally declaring its
 * analysis outputs (ADR-016). Defaults come from the run so the common case is
 * a name and one click.
 */
export function SaveTaskForm({
  run,
  disabled,
  onSaved,
}: {
  run: RunRecord;
  disabled: boolean;
  onSaved: (tasks: RepeatableTask[]) => void;
}) {
  const dict = useDictionary().run.saveTask;
  const defaults = useMemo(() => analysisDefaults(run), [run]);
  const [name, setName] = useState("");
  const [declare, setDeclare] = useState(defaults.declare);
  const [requiresReview, setRequiresReview] = useState(true);
  const [resultPath, setResultPath] = useState(defaults.result);
  const [evidencePath, setEvidencePath] = useState(defaults.evidence);
  const [inputsPath, setInputsPath] = useState(defaults.inputs);
  const [implementations, setImplementations] = useState(defaults.implementation);
  const [params, setParams] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const ready = name.trim().length > 0 && (!declare || resultPath.trim().length > 0);

  async function save() {
    if (!ready) {
      return;
    }
    const analysis: TaskAnalysisSpec | undefined = declare
      ? {
          name: name.trim(),
          requiresReview,
          resultPath: resultPath.trim(),
          evidencePath: evidencePath.trim() || null,
          inputsPath: inputsPath.trim() || null,
          implementationPaths: implementations
            .split(/[\n,]/)
            .map((path) => path.trim())
            .filter((path) => path.length > 0),
          params: params
            .split("\n")
            .map((line) => line.trim())
            .filter((line) => line.length > 0)
            .map((line) => {
              const [parameter, ...rest] = line.split("=");
              const value = rest.join("=").trim();
              return { name: parameter.trim(), default: value.length > 0 ? value : null };
            }),
        }
      : undefined;
    setBusy(true);
    setError(null);
    try {
      onSaved(await api.saveTask(run.id, name.trim(), analysis));
      setName("");
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-2 rounded-md border p-2">
      <div className="flex flex-wrap items-center gap-2">
        <Input
          value={name}
          onChange={(event) => setName(event.target.value)}
          placeholder={dict.namePlaceholder}
          disabled={disabled || busy}
          className="h-7 max-w-xs text-xs"
        />
        <Button size="sm" disabled={disabled || busy || !ready} onClick={() => void save()}>
          <Save />
          {dict.save}
        </Button>
      </div>

      <label className="flex items-center gap-2 text-[11px]">
        <input
          type="checkbox"
          checked={declare}
          disabled={disabled || busy}
          onChange={(event) => setDeclare(event.target.checked)}
        />
        {dict.declareLabel}
      </label>

      {declare && (
        <div className="grid gap-2 sm:grid-cols-2">
          <Input
            value={resultPath}
            onChange={(event) => setResultPath(event.target.value)}
            placeholder={dict.resultPlaceholder}
            disabled={disabled || busy}
            className="text-xs"
          />
          <Input
            value={evidencePath}
            onChange={(event) => setEvidencePath(event.target.value)}
            placeholder={dict.evidencePlaceholder}
            disabled={disabled || busy}
            className="text-xs"
          />
          <Input
            value={inputsPath}
            onChange={(event) => setInputsPath(event.target.value)}
            placeholder={dict.inputsPlaceholder}
            disabled={disabled || busy}
            className="text-xs"
          />
          <Input
            value={implementations}
            onChange={(event) => setImplementations(event.target.value)}
            placeholder={dict.implementationPlaceholder}
            disabled={disabled || busy}
            className="text-xs"
          />
          <label className="flex items-center gap-2 text-[11px]">
            <input
              type="checkbox"
              checked={requiresReview}
              disabled={disabled || busy}
              onChange={(event) => setRequiresReview(event.target.checked)}
            />
            {dict.requiresReview}
          </label>
          <Textarea
            value={params}
            onChange={(event) => setParams(event.target.value)}
            placeholder={dict.paramsPlaceholder}
            disabled={disabled || busy}
            className="min-h-14 text-xs"
          />
        </div>
      )}

      {error && <ErrorNotice variant="compact" message={error} />}
    </div>
  );
}
