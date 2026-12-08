import { ArrowLeft, Check, Copy, FileCode } from "lucide-react";
import { useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";

import { scriptSelectionKey, type ScriptSelection } from "./script-selection";

export function ScriptDetail({ selection, onClose }: { selection: ScriptSelection; onClose: () => void }) {
  const dict = useDictionary().inspector.script;
  const formatTime = useFormatTime();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [fileCode, setFileCode] = useState("");
  const [fileError, setFileError] = useState<string | null>(null);
  const selectionKey = scriptSelectionKey(selection);
  const declared = selection.kind === "declared";
  const filePath = declared ? selection.script.path : null;

  useEffect(() => {
    let cancelled = false;
    setCopyState("idle");
    setFileCode("");
    setFileError(null);
    if (filePath) {
      void api
        .readArtifact(filePath)
        .then((preview) => {
          if (!cancelled) {
            setFileCode(preview.text ?? "");
          }
        })
        .catch((caught) => {
          if (!cancelled) {
            setFileError(errorMessage(caught));
          }
        });
    }
    return () => {
      cancelled = true;
    };
  }, [selectionKey, filePath]);

  const name = declared ? selection.script.name : selection.record.name;
  const language = declared ? selection.script.language : "sql";
  const code = filePath ? fileCode : declared ? selection.script.code : selection.record.implementation;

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
      <header className="shrink-0 space-y-2">
        <div className="flex items-center justify-between gap-2">
          <Button size="sm" variant="ghost" className="h-7 px-2 text-xs" onClick={onClose}>
            <ArrowLeft className="size-3.5" />
            {dict.back}
          </Button>
          <Button size="sm" variant="outline" className="h-7 px-2 text-xs" onClick={() => void copyCode()}>
            {copyState === "copied" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
            {dict.copy}
          </Button>
        </div>
        <div className="flex min-w-0 items-center gap-2">
          <FileCode className="size-4 shrink-0 text-muted-foreground" />
          <h2 className="min-w-0 flex-1 truncate text-sm font-medium" title={name}>
            {name}
          </h2>
          <Badge variant="outline" className="shrink-0 uppercase">
            {language}
          </Badge>
        </div>
      </header>

      <dl className="shrink-0 space-y-1 rounded-md bg-muted/40 p-2 text-[11px]">
        {declared ? (
          <>
            <DetailField label={dict.taskLabel} value={selection.taskName} />
            <DetailField label={dict.nodeLabel} value={selection.script.nodeId} mono />
            {filePath && <DetailField label={dict.pathLabel} value={filePath} mono />}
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
