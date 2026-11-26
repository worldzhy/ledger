import { useEffect, useState } from "react";
import { Play, Save, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { api, errorMessage } from "@/lib/api";
import type { RepeatableTask, RunRecord, TaskAnalysisSpec } from "@/lib/generated";
import { networkLabel } from "@/lib/labels";

/** Builds the analysis declaration from the save form, if it is enabled. */
function analysisSpecFromForm(options: {
  enabled: boolean;
  name: string;
  requiresReview: boolean;
  resultPath: string;
  evidencePath: string;
  inputsPath: string;
  implementationPaths: string;
  paramDefaults: string;
}): TaskAnalysisSpec | undefined {
  if (!options.enabled) {
    return undefined;
  }
  return {
    name: options.name,
    requiresReview: options.requiresReview,
    resultPath: options.resultPath.trim(),
    evidencePath: options.evidencePath.trim() || null,
    inputsPath: options.inputsPath.trim() || null,
    implementationPaths: options.implementationPaths
      .split(/[\n,]/)
      .map((path) => path.trim())
      .filter((path) => path.length > 0),
    params: options.paramDefaults
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line.length > 0)
      .map((line) => {
        const [parameter, ...rest] = line.split("=");
        const value = rest.join("=").trim();
        return { name: parameter.trim(), default: value.length > 0 ? value : null };
      }),
  };
}

export function TasksCard({
  record,
  workspace,
  disabled,
  onRun,
}: {
  record: RunRecord | null;
  workspace: string | null;
  disabled: boolean;
  onRun: (task: RepeatableTask) => void;
}) {
  const [tasks, setTasks] = useState<RepeatableTask[]>([]);
  const [name, setName] = useState("");
  const [declareAnalysis, setDeclareAnalysis] = useState(false);
  const [requiresReview, setRequiresReview] = useState(true);
  const [resultPath, setResultPath] = useState("outputs/result.parquet");
  const [evidencePath, setEvidencePath] = useState("outputs/evidence.parquet");
  const [inputsPath, setInputsPath] = useState("");
  const [implementationPaths, setImplementationPaths] = useState("");
  const [paramDefaults, setParamDefaults] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (!workspace) {
      setTasks([]);
      return;
    }
    void (async () => {
      try {
        const next = await api.listTasks();
        if (!cancelled) {
          setTasks(next);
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
  }, [workspace]);

  const savable =
    record !== null &&
    record.exitCode === 0 &&
    !record.timedOut &&
    (!record.verification || !record.verification.applicable || record.verification.passed);
  const analysisReady = !declareAnalysis || resultPath.trim().length > 0;

  async function save() {
    if (!record || name.trim().length === 0 || !analysisReady) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const spec = analysisSpecFromForm({
        enabled: declareAnalysis,
        name: name.trim(),
        requiresReview,
        resultPath,
        evidencePath,
        inputsPath,
        implementationPaths,
        paramDefaults,
      });
      setTasks(await api.saveTask(record.id, name.trim(), spec));
      setName("");
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    setBusy(true);
    setError(null);
    try {
      setTasks(await api.deleteTask(id));
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle>可重复任务</CardTitle>
        <CardDescription>
          在运行记录里选中一次成功运行即可固化；任务保存在工作区的 .ledger/tasks.json，随时按原命令重跑。
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {savable && (
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2">
              <Input
                value={name}
                onChange={(event) => setName(event.target.value)}
                placeholder="任务名称，例如：月度对账"
                disabled={disabled || busy}
                className="max-w-xs"
              />
              <Button
                size="sm"
                variant="outline"
                disabled={disabled || busy || name.trim().length === 0 || !analysisReady}
                onClick={() => void save()}
              >
                <Save />
                固化为任务
              </Button>
            </div>

            <div className="space-y-2 rounded-md border p-2">
              <label className="flex items-center gap-2 text-xs">
                <input
                  type="checkbox"
                  checked={declareAnalysis}
                  disabled={disabled || busy}
                  onChange={(event) => setDeclareAnalysis(event.target.checked)}
                />
                固化为分析流程（运行后自动登记分析结果）
              </label>

              {declareAnalysis && (
                <div className="grid gap-2 sm:grid-cols-2">
                  <Input
                    value={resultPath}
                    onChange={(event) => setResultPath(event.target.value)}
                    placeholder="结果文件，如 outputs/result.parquet（必填）"
                    disabled={disabled || busy}
                  />
                  <Input
                    value={evidencePath}
                    onChange={(event) => setEvidencePath(event.target.value)}
                    placeholder="证据文件，如 outputs/evidence.parquet"
                    disabled={disabled || busy}
                  />
                  <Input
                    value={inputsPath}
                    onChange={(event) => setInputsPath(event.target.value)}
                    placeholder="输入清单，如 outputs/inputs.json"
                    disabled={disabled || busy}
                  />
                  <Input
                    value={implementationPaths}
                    onChange={(event) => setImplementationPaths(event.target.value)}
                    placeholder="实现文件，逗号分隔"
                    disabled={disabled || busy}
                  />
                  <label className="flex items-center gap-2 text-xs">
                    <input
                      type="checkbox"
                      checked={requiresReview}
                      disabled={disabled || busy}
                      onChange={(event) => setRequiresReview(event.target.checked)}
                    />
                    结果需要人工复核
                  </label>
                  <Textarea
                    value={paramDefaults}
                    onChange={(event) => setParamDefaults(event.target.value)}
                    placeholder={"参数默认值，每行 name=value\nthreshold=0.8"}
                    rows={3}
                    disabled={disabled || busy}
                    className="min-h-16 text-xs"
                  />
                </div>
              )}
            </div>
          </div>
        )}

        {error && <ErrorNotice variant="compact" message={error} />}

        {tasks.length === 0 ? (
          <p className="text-xs text-muted-foreground">还没有已保存的任务。</p>
        ) : (
          <ul className="divide-y rounded-md border">
            {tasks.map((task) => (
              <li key={task.id} className="flex flex-wrap items-center justify-between gap-3 px-3 py-2 text-xs">
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-medium">{task.name}</span>
                    <Badge variant="outline">{task.network === "enabled" ? "联网" : "离线"}</Badge>
                    {task.analysis && (
                      <Badge variant="secondary">
                        {task.analysis.requiresReview ? "分析 · 需复核" : "分析 · 自动"}
                      </Badge>
                    )}
                  </div>
                  <div className="break-all font-mono text-muted-foreground">{task.command}</div>
                  <div className="text-muted-foreground">
                    来源运行 {task.originRunId} · {networkLabel(task.network)}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <Button size="sm" disabled={disabled || busy} onClick={() => onRun(task)}>
                    <Play />
                    重跑
                  </Button>
                  <Button size="sm" variant="ghost" disabled={disabled || busy} onClick={() => void remove(task.id)}>
                    <Trash2 />
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
