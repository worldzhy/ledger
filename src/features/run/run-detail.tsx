import { useEffect, useState } from "react";
import { ArrowLeft, RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary, useLocale } from "@/i18n/locale";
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
  const copy = useDictionary().run.detail;
  const localeTag = useLocale().locale === "chinese" ? "zh-CN" : "en-US";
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
      setNotice({ tone: "success", text: copy.restoredNotice });
    } catch (caught) {
      setNotice({ tone: "error", text: errorMessage(caught) });
    } finally {
      setRestoring(false);
    }
  }

  const statusBadge = run.timedOut
    ? copy.statusTimedOut
    : run.exitCode === null
      ? copy.statusRunning
      : `${copy.statusExitCode} ${run.exitCode}`;

  return (
    <div className="space-y-4 text-xs">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" className="h-7 gap-1 px-2 text-xs" onClick={onBack}>
          <ArrowLeft className="size-3.5" />
          {copy.backToList}
        </Button>
        <Badge variant={succeeded ? "success" : "destructive"}>{statusBadge}</Badge>
        {run.taskId && <Badge variant="outline">{copy.badgeTaskRerun}</Badge>}
        <span className="ml-auto text-[10px] text-muted-foreground">{formatTime(run.startedAt)}</span>
      </div>

      <Section title={copy.sectionExec}>
        <Field label={copy.sectionExecCommand} mono>
          {run.command}
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label={copy.sectionExecDuration}>
            {run.durationMs.toLocaleString(localeTag)} {copy.sectionExecDurationUnit}
          </Field>
          <Field label={copy.sectionExecWorkingDir} mono>
            {run.workingDirectory}
          </Field>
          <Field label={copy.sectionExecEngine}>
            {engineLabel(run.engine)} {run.engineVersion}
          </Field>
          <Field label={copy.sectionExecNetwork}>{networkLabel(run.network)}</Field>
        </div>
        <Field label={copy.sectionExecLimits}>{limitSummary(run.limits)}</Field>
        <Field label={copy.sectionExecImage} mono>
          {run.image} · {shortHash(run.imageDigest)}
        </Field>
        {run.artifacts.length > 0 && (
          <Field label={copy.sectionExecArtifactHash} mono>
            {shortHash(run.contentHash)}
          </Field>
        )}
      </Section>

      <Section title={copy.sectionVerify}>
        {!verification ? (
          <p className="text-muted-foreground">{copy.verifyNoChecklist}</p>
        ) : !verification.applicable ? (
          <>
            <Badge variant="outline">{copy.verifyNotApplicable}</Badge>
            <p className="text-muted-foreground">{copy.verifyNotApplicableReason}</p>
          </>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant={verification.passed ? "success" : "destructive"}>
                {verification.passed ? copy.verifyPassed : copy.verifyFailed}
              </Badge>
              <span className="text-muted-foreground">
                {verification.rules.length} {copy.verifyRulesSummary} · {verification.durationMs}{" "}
                {copy.verifyDurationUnit}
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

      <Section title={copy.sectionDeps}>
        {run.dependencies ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label={copy.depsType}>{dependencyLabel(run.dependencies.kind)}</Field>
              <Field label={copy.depsCache}>{cacheStateLabel(run.dependencies.cacheHit)}</Field>
              <Field label={copy.depsManifest} mono>
                {run.dependencies.manifestPath}
              </Field>
              <Field label={copy.depsLockfile} mono>
                {run.dependencies.lockPath}
              </Field>
              <Field label={copy.depsPlatform}>{run.dependencies.platform}</Field>
              <Field label={copy.depsDuration}>
                {run.dependencies.durationMs} {copy.verifyDurationUnit}
              </Field>
              <Field label={copy.depsLockHash} mono>
                {shortHash(run.dependencies.lockHash)}
              </Field>
              <Field label={copy.depsPackageSource} mono>
                {run.dependencies.packageIndex}
              </Field>
            </div>
            {run.dependencies.lockLog && <Stream label={copy.depsLockLog} stream={run.dependencies.lockLog} />}
            {run.dependencies.installLog && <Stream label={copy.depsInstallLog} stream={run.dependencies.installLog} />}
          </>
        ) : (
          <p className="text-muted-foreground">{copy.depsNone}</p>
        )}
      </Section>

      <Section title={`${copy.sectionArtifacts} · ${run.artifacts.length}`}>
        {run.artifacts.length === 0 ? (
          <p className="text-muted-foreground">{copy.artifactsNone}</p>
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
                  {copy.preview}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Section>

      {succeeded && (!verification || !verification.applicable || verification.passed) && (
        <Section title={copy.sectionFreeze}>
          <p className="text-muted-foreground">{copy.freezeDescription}</p>
          <SaveTaskForm key={run.id} run={run} disabled={disabled} onSaved={() => onTaskSaved?.()} />
        </Section>
      )}

      <Section title={copy.sectionSnapshot}>
        {run.snapshot ? (
          <>
            <div className="grid grid-cols-2 gap-3">
              <Field label={copy.snapshotGranularity}>{granularityLabel(run.snapshot.granularity)}</Field>
              <Field label={copy.snapshotFileCount}>{run.snapshot.fileCount}</Field>
              <Field label={copy.snapshotSize}>{formatBytes(run.snapshot.totalBytes)}</Field>
            </div>
            <Field label={copy.snapshotPath} mono>
              {run.snapshot.path}
            </Field>
            {confirming ? (
              <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-2">
                <p className="text-destructive">{copy.restoreWarning}</p>
                <div className="flex gap-2">
                  <Button
                    size="sm"
                    variant="destructive"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => void restore()}
                  >
                    {restoring ? copy.restoreConfirming : copy.restoreConfirm}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-6 text-[11px]"
                    disabled={restoring}
                    onClick={() => setConfirming(false)}
                  >
                    {copy.restoreCancel}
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
                {copy.restoreAction}
              </Button>
            )}
          </>
        ) : (
          <p className="text-muted-foreground">{copy.snapshotNone}</p>
        )}
        {notice &&
          (notice.tone === "error" ? (
            <ErrorNotice variant="compact" message={notice.text} />
          ) : (
            <p className="text-success">{notice.text}</p>
          ))}
      </Section>

      <Section title={copy.sectionOutput}>
        <Stream label="stdout" stream={run.stdout} />
        <Stream label="stderr" stream={run.stderr} />
        <Field label={copy.outputRunDir} mono>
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
  const copy = useDictionary().run.detail;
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
          <p className="text-[10px] text-muted-foreground">{copy.streamEmpty}</p>
        )
      ) : (
        <p className="text-[10px] text-muted-foreground">{copy.streamTooLarge}</p>
      )}
    </div>
  );
}
