import { Check, Copy, FileCode } from "lucide-react";
import { useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";

import { scriptSelectionKey, type ScriptSelection } from "./script-selection";

export function ScriptDetail({ selection }: { selection: ScriptSelection }) {
  const dict = useDictionary().inspector.script;
  const formatTime = useFormatTime();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [loadedCode, setLoadedCode] = useState("");
  const [fileError, setFileError] = useState<string | null>(null);
  const selectionKey = scriptSelectionKey(selection);
  const declared = selection.kind === "declared";
  const definition = selection.kind === "definition";
  const filePath = declared ? selection.script.path : null;
  const scriptId = definition ? selection.script.scriptId : null;

  useEffect(() => {
    let cancelled = false;
    setCopyState("idle");
    setLoadedCode("");
    setFileError(null);
    const load = filePath
      ? () => api.readArtifact(filePath).then((preview) => preview.text ?? "")
      : scriptId
        ? () => api.readTransformScript(scriptId)
        : null;
    if (load) {
      void load()
        .then((source) => {
          if (!cancelled) setLoadedCode(source);
        })
        .catch((caught) => {
          if (!cancelled) setFileError(errorMessage(caught));
        });
    }
    return () => {
      cancelled = true;
    };
  }, [selectionKey, filePath, scriptId]);

  const name = declared || definition ? selection.script.name : selection.record.name;
  const code = declared
    ? filePath
      ? loadedCode
      : selection.script.code
    : definition
      ? loadedCode
      : selection.record.implementation;

  async function copyCode() {
    if (!navigator.clipboard) {
      setCopyState("failed");
      return;
    }
    try {
      await navigator.clipboard.writeText(code);
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <header className="shrink-0">
        <div className="flex min-w-0 items-center gap-2">
          <FileCode className="size-4 shrink-0 text-muted-foreground" />
          <h2 className="min-w-0 flex-1 truncate text-sm font-medium" title={name}>
            {name}
          </h2>
          <Button size="sm" variant="outline" className="h-7 shrink-0 px-2 text-xs" onClick={() => void copyCode()}>
            {copyState === "copied" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
            {dict.copy}
          </Button>
        </div>
      </header>

      <dl className="shrink-0 space-y-1 rounded-md bg-muted/40 p-2 text-[11px]">
        {declared ? (
          <>
            <DetailField label={dict.taskLabel} value={selection.taskName} />
            <DetailField label={dict.nodeLabel} value={selection.script.nodeId} mono />
            {filePath && <DetailField label={dict.pathLabel} value={filePath} mono />}
          </>
        ) : definition ? (
          <>
            <DetailField label={dict.kindLabel} value={dict.definitionLabel} />
            <DetailField label={dict.languageLabel} value={selection.script.language.toUpperCase()} />
            <DetailField label={dict.hashLabel} value={selection.script.scriptHash.slice(0, 12)} mono />
            <DetailField label={dict.createdAtLabel} value={formatTime(selection.script.createdAt)} />
          </>
        ) : (
          <>
            <DetailField label={dict.kindLabel} value={dict.adhocLabel} />
            <DetailField label={dict.hashLabel} value={selection.record.scriptHash.slice(0, 12)} mono />
            <DetailField label={dict.startedAtLabel} value={formatTime(selection.record.startedAt)} />
          </>
        )}
      </dl>

      {copyState !== "idle" && (
        <p
          role="status"
          className={`shrink-0 text-[11px] ${copyState === "failed" ? "text-destructive" : "text-muted-foreground"}`}
        >
          {copyState === "copied" ? dict.copied : dict.copyFailed}
        </p>
      )}

      {fileError && (
        <p role="alert" className="shrink-0 text-[11px] text-destructive">
          {dict.loadFailed}: {fileError}
        </p>
      )}

      <pre className="min-h-0 flex-1 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre">
        <code>{code}</code>
      </pre>
    </div>
  );
}

function DetailField({ label, value, mono = false }: { label: string; value: string; mono?: boolean }) {
  return (
    <div className="flex items-start gap-2">
      <dt className="shrink-0 text-muted-foreground">{label}</dt>
      <dd className={`min-w-0 flex-1 break-all text-right ${mono ? "font-mono" : ""}`}>{value}</dd>
    </div>
  );
}
