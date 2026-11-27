import { useEffect, useState } from "react";
import { ArrowLeft, RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary, useFormatTime, useLocale } from "@/i18n/locale";
import { errorMessage } from "@/lib/api";
import type { OutputStream, RunRecord } from "@/lib/generated";
import {
  cacheStateLabel,
  changeLabel,
  checkStatusLabel,
  dependencyLabel,
  engineLabel,
  formatBytes,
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
  const labels = useDictionary().labels;
  const dict = useDictionary().run.detail;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
  const formatTime = useFormatTime();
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
      setNotice({ tone: "success", text: dict.restoredNotice });
    } catch (caught) {
      setNotice({ tone: "error", text: errorMessage(caught) });
    } finally {
      setRestoring(false);
    }
  }

  const statusBadge = run.timedOut
    ? dict.statusTimedOut
    : run.exitCode === null
      ? dict.statusRunning
      : `${dict.statusExitCode} ${run.exitCode}`;

  return (
    <div className="space-y-4 text-xs">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" className="h-7 gap-1 px-2 text-xs" onClick={onBack}>
          <ArrowLeft className="size-3.5" />
          {dict.backToList}
        </Button>
        <Badge variant={succeeded ? "success" : "destructive"}>{statusBadge}</Badge>
        {run.taskId && <Badge variant="outline">{dict.badgeTaskRerun}</Badge>}
        <span className="ml-auto text-[10px] text-muted-foreground">{formatTime(run.startedAt)}</span>
      </div>

      <Section title={dict.sectionExec}>
        <Field label={dict.sectionExecCommand} mono>
          {run.command}
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label={dict.sectionExecDuration}>
            {run.durationMs.toLocaleString(localeTag)} {dict.sectionExecDurationUnit}
          </Field>
          <Field label={dict.sectionExecWorkingDir} mono>
            {run.workingDirectory}
          </Field>
          <Field label={dict.sectionExecEngine}>
            {engineLabel(run.engine)} {run.engineVersion}
          </Field>
          <Field label={dict.sectionExecNetwork}>{networkLabel(labels, run.network)}</Field>
        </div>
        <Field label={dict.sectionExecLimits}>{limitSummary(labels, run.limits)}</Field>
        <Field label={dict.sectionExecImage} mono>
          {run.image} · {shortHash(run.imageDigest)}
        </Field>
        {run.artifacts.length > 0 && (
          <Field label={dict.sectionExecArtifactHash} mono>
            {shortHash(run.contentHash)}
          </Field>
        )}
      </Section>

      <Section title={dict.sectionVerify}>
        {!verification ? (
          <p className="text-muted-foreground">{dict.verifyNoChecklist}</p>
        ) : !verification.applicable ? (
          <>
            <Badge variant="outline">{dict.verifyNotApplicable}</Badge>
            <p className="text-muted-foreground">{dict.verifyNotApplicableReason}</p>
          </>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={verification.passed ? "success" : "destructive"}>
                {verification.passed ? dict.verifyPassed : dict.verifyFailed}
              </Badge>
              <span className="text-muted-foreground">
                {verification.rules.length} {dict.verifyRulesSummary} · {verification.durationMs}{" "}
                {dict.verifyDurationUnit}
              </span>
            </div>
            <p className="break-all font-mono text-[10px] text-muted-foreground">
              {verification.rulesPath} · {shortHash(verification.rulesHash)}
            </p>
            <ul className="divide-y rounded-md border">
              {verification.rules.map((rule) => (
                <li key={rule.index} className="space-y-0.5 px-2 py-1.5">
                  <div className="flex items-center gap-2">
                    <Badge variant={CHECK_TONE[rule.status]}>{checkStatusLabel(labels, rule.status)}</Badge>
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

      <Section title={dict.sectionDeps}>
        {run.dependencies ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label={dict.depsType}>{dependencyLabel(run.dependencies.kind)}</Field>
              <Field label={dict.depsCache}>{cacheStateLabel(labels, run.dependencies.cacheHit)}</Field>
              <Field label={dict.depsManifest} mono>
                {run.dependencies.manifestPath}
              </Field>
              <Field label={dict.depsLockfile} mono>
                {run.dependencies.lockPath}
              </Field>
              <Field label={dict.depsPlatform}>{run.dependencies.platform}</Field>
              <Field label={dict.depsDuration}>
                {run.dependencies.durationMs} {dict.verifyDurationUnit}
              </Field>
              <Field label={dict.depsLockHash} mono>
                {shortHash(run.dependencies.lockHash)}
              </Field>
              <Field label={dict.depsPackageSource} mono>
                {run.dependencies.packageIndex}
              </Field>
            </div>
            {run.dependencies.lockLog && <Stream label={dict.depsLockLog} stream={run.dependencies.lockLog} />}
            {run.dependencies.installLog && <Stream label={dict.depsInstallLog} stream={run.dependencies.installLog} />}
          </>
        ) : (
          <p className="text-muted-foreground">{dict.depsNone}</p>
        )}
      </Section>

      <Section title={`${dict.sectionArtifacts} · ${run.artifacts.length}`}>
        {run.artifacts.length === 0 ? (
          <p className="text-muted-foreground">{dict.artifactsNone}</p>
        ) : (
          <ul className="divide-y rounded-md border">
            {run.artifacts.map((artifact) => (
              <li key={artifact.path} className="flex items-start justify-between gap-2 px-2 py-1.5">
                <div className="min-w-0 space-y-0.5">
                  <p className="break-all font-mono">{artifact.path}</p>
                  <p className="text-[10px] text-muted-foreground">
                    {changeLabel(labels, artifact.change)} · {formatBytes(artifact.sizeBytes)} ·{" "}
                    {shortHash(artifact.contentHash)}
                  </p>
                </div>
                <Button
                  size="sm"
                  variant="ghost"
                  className="h-6 shrink-0 px-2 text-[11px]"
                  onClick={() => onPreview(artifact.path)}
                >
                  {dict.preview}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Section>

      {succeeded && (!verification || !verification.applicable || verification.passed) && (
        <Section title={dict.sectionFreeze}>
          <p className="text-muted-foreground">{dict.freezeDescription}</p>
          <SaveTaskForm key={run.id} run={run} disabled={disabled} onSaved={() => onTaskSaved?.()} />
        </Section>
      )}

      <Section title={dict.sectionSnapshot}>
        {run.snapshot ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label={dict.snapshotGranularity}>{granularityLabel(run.snapshot.granularity)}</Field>
              <Field label={dict.snapshotFileCount}>{run.snapshot.fileCount}</Field>
              <Field label={dict.snapshotSize}>{formatBytes(run.snapshot.totalBytes)}</Field>
            </div>
            <Field label={dict.snapshotPath} mono>
              {run.snapshot.path}
            </Field>
            {confirming ? (
              <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-2">
                <p className="text-destructive">{dict.restoreWarning}</p>
                <div className="flex gap-2">
                  <Button
                    size="sm"
                    variant="destructive"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => void restore()}
                  >
                    {restoring ? dict.restoreConfirming : dict.restoreConfirm}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => setConfirming(false)}
                  >
                    {dict.restoreCancel}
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
                {dict.restoreAction}
              </Button>
            )}
          </>
        ) : (
          <p className="text-muted-foreground">{dict.snapshotNone}</p>
        )}
        {notice &&
          (notice.tone === "error" ? (
            <ErrorNotice variant="compact" message={notice.text} />
          ) : (
            <p className="text-success">{notice.text}</p>
          ))}
      </Section>

      <Section title={dict.sectionOutput}>
        <Stream label="stdout" stream={run.stdout} />
        <Stream label="stderr" stream={run.stderr} />
        <Field label={dict.outputRunDir} mono>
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
  const dict = useDictionary().run.detail;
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
          <p className="text-[10px] text-muted-foreground">{dict.streamEmpty}</p>
        )
      ) : (
        <p className="text-[10px] text-muted-foreground">{dict.streamTooLarge}</p>
      )}
    </div>
  );
}
