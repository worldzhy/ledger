import { useEffect, useState } from "react";
import { ArrowLeft, RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { errorMessage } from "@/lib/api";
import type { OutputStream, RunRecord } from "@/lib/generated";
import {
  cacheStateLabel,
  changeLabel,
  checkStatusLabel,
  dependencyLabel,
  engineLabel,
  formatBytes,
  formatTime,
  granularityLabel,
  limitSummary,
  networkLabel,
  shortHash,
} from "@/lib/labels";

import { Field } from "./record-field";
import { SaveTaskForm } from "./save-task-form";

const CHECK_TONE = {
  passed: "success",
  failed: "destructive",
  error: "outline",
} as const;

/**
 * Full record of one run: what ran, how it was verified, what it produced and
 * the snapshot it can be rolled back to.
 */
export function RunDetail({
  run,
  disabled,
  onBack,
  onRestore,
  onPreview,
  onTaskSaved,
}: {
  run: RunRecord;
  disabled: boolean;
  onBack: () => void;
  onRestore: (runId: string) => Promise<void>;
  onPreview: (path: string) => void;
  onTaskSaved?: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  const [restoring, setRestoring] = useState(false);
  const [notice, setNotice] = useState<{ tone: "error" | "success"; text: string } | null>(null);

  useEffect(() => {
    setConfirming(false);
    setNotice(null);
  }, [run.id]);

  const succeeded = run.exitCode === 0 && !run.timedOut;
  const verification = run.verification;

  async function restore() {
    setRestoring(true);
    setNotice(null);
    try {
      await onRestore(run.id);
      setConfirming(false);
      setNotice({ tone: "success", text: "已恢复到该运行开始前的工作区状态。" });
    } catch (caught) {
      setNotice({ tone: "error", text: errorMessage(caught) });
    } finally {
      setRestoring(false);
    }
  }

  return (
    <div className="space-y-4 text-xs">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" className="h-7 gap-1 px-2 text-xs" onClick={onBack}>
          <ArrowLeft className="size-3.5" />
          运行列表
        </Button>
        <Badge variant={succeeded ? "success" : "destructive"}>
          {run.timedOut ? "超时" : run.exitCode === null ? "运行中" : `退出码 ${run.exitCode}`}
        </Badge>
        {run.taskId && <Badge variant="outline">任务重跑</Badge>}
        <span className="ml-auto text-[10px] text-muted-foreground">{formatTime(run.startedAt)}</span>
      </div>

      <Section title="执行">
        <Field label="命令" mono>
          {run.command}
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="耗时">{run.durationMs.toLocaleString("zh-CN")} ms</Field>
          <Field label="工作目录" mono>
            {run.workingDirectory}
          </Field>
          <Field label="引擎">
            {engineLabel(run.engine)} {run.engineVersion}
          </Field>
          <Field label="网络">{networkLabel(run.network)}</Field>
        </div>
        <Field label="资源上限">{limitSummary(run.limits)}</Field>
        <Field label="镜像" mono>
          {run.image} · {shortHash(run.imageDigest)}
        </Field>
        {run.artifacts.length > 0 && (
          <Field label="产物哈希" mono>
            {shortHash(run.contentHash)}
          </Field>
        )}
      </Section>

      <Section title="校验">
        {!verification ? (
          <p className="text-muted-foreground">该项目没有校验清单，本次运行没有可信判定。</p>
        ) : !verification.applicable ? (
          <>
            <Badge variant="outline">校验不适用</Badge>
            <p className="text-muted-foreground">本次运行没有产生产物变更，因此未执行校验规则。</p>
          </>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={verification.passed ? "success" : "destructive"}>
                {verification.passed ? "校验通过" : "结果不可信"}
              </Badge>
              <span className="text-muted-foreground">
                {verification.rules.length} 条规则 · {verification.durationMs} ms
              </span>
            </div>
            <p className="break-all font-mono text-[10px] text-muted-foreground">
              {verification.rulesPath} · {shortHash(verification.rulesHash)}
            </p>
            <ul className="divide-y rounded-md border">
              {verification.rules.map((rule) => (
                <li key={rule.index} className="space-y-0.5 px-2 py-1.5">
                  <div className="flex items-center gap-2">
                    <Badge variant={CHECK_TONE[rule.status]}>{checkStatusLabel(rule.status)}</Badge>
                    <span className="font-mono">{rule.rule}</span>
                  </div>
                  <p className="break-all text-[10px] text-muted-foreground">{rule.target}</p>
                  {rule.detail && <p className="break-words text-[10px]">{rule.detail}</p>}
                </li>
              ))}
            </ul>
          </>
        )}
      </Section>

      <Section title="依赖装配">
        {run.dependencies ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label="类型">{dependencyLabel(run.dependencies.kind)}</Field>
              <Field label="缓存">{cacheStateLabel(run.dependencies.cacheHit)}</Field>
              <Field label="清单" mono>
                {run.dependencies.manifestPath}
              </Field>
              <Field label="锁文件" mono>
                {run.dependencies.lockPath}
              </Field>
              <Field label="平台">{run.dependencies.platform}</Field>
              <Field label="耗时">{run.dependencies.durationMs} ms</Field>
              <Field label="锁哈希" mono>
                {shortHash(run.dependencies.lockHash)}
              </Field>
              <Field label="包源" mono>
                {run.dependencies.packageIndex}
              </Field>
            </div>
            {run.dependencies.lockLog && <Stream label="锁日志" stream={run.dependencies.lockLog} />}
            {run.dependencies.installLog && <Stream label="安装日志" stream={run.dependencies.installLog} />}
          </>
        ) : (
          <p className="text-muted-foreground">本次运行没有检测到需要装配的依赖清单。</p>
        )}
      </Section>

      <Section title={`产物 · ${run.artifacts.length}`}>
        {run.artifacts.length === 0 ? (
          <p className="text-muted-foreground">本次运行没有新增或修改工作区文件。</p>
        ) : (
          <ul className="divide-y rounded-md border">
            {run.artifacts.map((artifact) => (
              <li key={artifact.path} className="flex items-start justify-between gap-2 px-2 py-1.5">
                <div className="min-w-0 space-y-0.5">
                  <p className="break-all font-mono">{artifact.path}</p>
                  <p className="text-[10px] text-muted-foreground">
                    {changeLabel(artifact.change)} · {formatBytes(artifact.sizeBytes)} ·{" "}
                    {shortHash(artifact.contentHash)}
                  </p>
                </div>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 shrink-0 px-2 text-[11px]"
                  onClick={() => onPreview(artifact.path)}
                >
                  预览
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Section>

      {succeeded && (!verification || !verification.applicable || verification.passed) && (
        <Section title="固化为任务">
          <p className="text-muted-foreground">
            把本次运行固化为可重跑的任务；勾选分析后，本次结果会立即登记，可直接去「复核」处理。
          </p>
          <SaveTaskForm key={run.id} run={run} disabled={disabled} onSaved={() => onTaskSaved?.()} />
        </Section>
      )}

      <Section title="快照">
        {run.snapshot ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label="粒度">{granularityLabel(run.snapshot.granularity)}</Field>
              <Field label="文件数">{run.snapshot.fileCount}</Field>
              <Field label="体积">{formatBytes(run.snapshot.totalBytes)}</Field>
            </div>
            <Field label="路径" mono>
              {run.snapshot.path}
            </Field>
            {confirming ? (
              <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-2">
                <p className="text-destructive">恢复会删除当前工作区中除 .ledger 与 .git 之外的内容，再写回该快照。</p>
                <div className="flex gap-2">
                  <Button
                    size="sm"
                    variant="destructive"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => void restore()}
                  >
                    {restoring ? "正在恢复…" : "确认恢复"}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => setConfirming(false)}
                  >
                    取消
                  </Button>
                </div>
              </div>
            ) : (
              <Button
                size="sm"
                variant="outline"
                className="gap-1"
                disabled={disabled}
                onClick={() => setConfirming(true)}
              >
                <RotateCcw className="size-3.5" />
                恢复到此快照
              </Button>
            )}
          </>
        ) : (
          <p className="text-muted-foreground">该运行没有快照（旧记录）。</p>
        )}
        {notice &&
          (notice.tone === "error" ? (
            <ErrorNotice variant="compact" message={notice.text} />
          ) : (
            <p className="text-success">{notice.text}</p>
          ))}
      </Section>

      <Section title="输出">
        <Stream label="stdout" stream={run.stdout} />
        <Stream label="stderr" stream={run.stderr} />
        <Field label="运行目录" mono>
          {run.runDirectory}
        </Field>
      </Section>
    </div>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="space-y-2">
      <h4 className="text-[11px] font-semibold tracking-tight text-muted-foreground">{title}</h4>
      {children}
    </section>
  );
}

function Stream({ label, stream }: { label: string; stream: OutputStream }) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-[10px] text-muted-foreground">
        <span>{label}</span>
        <span>
          {formatBytes(stream.bytes)} · {stream.path}
        </span>
      </div>
      {stream.inline !== null ? (
        stream.inline.length > 0 ? (
          <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-md border bg-muted/40 p-2 font-mono text-[10px]">
            {stream.inline}
          </pre>
        ) : (
          <p className="text-[10px] text-muted-foreground">无输出。</p>
        )
      ) : (
        <p className="text-[10px] text-muted-foreground">内容较大，仅保留在运行目录的日志文件中。</p>
      )}
    </div>
  );
}
