import { FileCode, Search } from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Input } from "@/components/ui/input";
import { useDictionary, useFormatTime } from "@/i18n/locale";
import { api, errorMessage } from "@/lib/api";

import {
  adhocScriptSelection,
  declaredScriptSelection,
  scriptSelectionKey,
  transformScriptSelection,
  type ScriptSelection,
} from "./script-selection";

export function ScriptsPanel({
  projectDir,
  refreshKey,
  onOpenScript,
}: {
  projectDir: string;
  refreshKey: string | number;
  onOpenScript: (selection: ScriptSelection) => void;
}) {
  const dict = useDictionary().conversation.sidebar.scripts;
  const formatTime = useFormatTime();
  const [scripts, setScripts] = useState<ScriptSelection[]>([]);
  const [query, setQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    setLoading(true);
    void (async () => {
      try {
        const [tasks, transforms, definitions] = await Promise.all([
          api.listTasks(),
          api.listTransforms(),
          api.listTransformScripts(),
        ]);
        const graphs = await Promise.all(tasks.map((task) => api.taskGraph(task.taskId)));
        if (cancelled) {
          return;
        }
        const declared = tasks.flatMap((task, index) =>
          (graphs[index]?.resources.scripts ?? []).map((script) => declaredScriptSelection(task, script)),
        );
        const adhoc = transforms
          .filter((record) => record.kind === "adhoc")
          .map((record) => adhocScriptSelection(record));
        setScripts([...declared, ...definitions.map(transformScriptSelection), ...adhoc]);
      } catch (caught) {
        if (!cancelled) {
          setError(errorMessage(caught));
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [projectDir, refreshKey]);

  const visible = useMemo(() => {
    const needle = query.trim().toLocaleLowerCase();
    if (!needle) {
      return scripts;
    }
    return scripts.filter((selection) => {
      const searchable =
        selection.kind === "declared"
          ? [
              selection.taskName,
              selection.script.name,
              selection.script.language,
              selection.script.code,
              selection.script.path ?? "",
            ]
          : selection.kind === "definition"
            ? [selection.script.name, selection.script.scriptId, selection.script.language, selection.script.scriptHash]
            : [selection.record.name, selection.record.transformId, selection.record.implementation];
      return searchable.some((value) => value.toLocaleLowerCase().includes(needle));
    });
  }, [query, scripts]);

  const declared = visible.filter((selection) => selection.kind === "declared");
  const adhoc = visible.filter((selection) => selection.kind !== "declared");
  const languages = new Map(
    scripts.flatMap((selection) =>
      selection.kind === "definition" ? [[selection.script.scriptHash, selection.script.language]] : [],
    ),
  );

  return (
    <div className="space-y-3">
      <div className="relative">
        <Search className="pointer-events-none absolute left-2.5 top-2 size-3.5 text-muted-foreground" />
        <Input
          value={query}
          className="h-8 pl-8 text-xs"
          placeholder={dict.searchPlaceholder}
          aria-label={dict.searchAria}
          onChange={(event) => setQuery(event.target.value)}
        />
      </div>

      {error && <ErrorNotice variant="compact" message={error} />}
      {loading && scripts.length === 0 ? (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.loading}</p>
      ) : scripts.length === 0 ? (
        <p className="rounded-md border border-dashed p-3 text-[11px] text-muted-foreground">{dict.empty}</p>
      ) : visible.length === 0 ? (
        <p className="px-2 py-1 text-[11px] text-muted-foreground">{dict.noResults}</p>
      ) : (
        <>
          <ScriptGroup
            title={dict.declaredGroup}
            scripts={declared}
            formatTime={formatTime}
            onOpenScript={onOpenScript}
          />
          <ScriptGroup
            title={dict.adhocGroup}
            scripts={adhoc}
            languages={languages}
            formatTime={formatTime}
            onOpenScript={onOpenScript}
          />
        </>
      )}
    </div>
  );
}

function ScriptGroup({
  title,
  scripts,
  languages = new Map(),
  formatTime,
  onOpenScript,
}: {
  title: string;
  scripts: ScriptSelection[];
  languages?: Map<string, string>;
  formatTime: (iso: string) => string;
  onOpenScript: (selection: ScriptSelection) => void;
}) {
  const dict = useDictionary().conversation.sidebar.scripts;
  if (scripts.length === 0) {
    return null;
  }
  return (
    <section className="space-y-1">
      <h3 className="px-2 text-[11px] font-medium text-muted-foreground">
        {title} ({scripts.length})
      </h3>
      <ul className="space-y-0.5">
        {scripts.map((selection) => {
          const declared = selection.kind === "declared";
          const definition = selection.kind === "definition";
          const name = declared || definition ? selection.script.name : selection.record.name;
          const language =
            declared || definition ? selection.script.language : (languages.get(selection.record.scriptHash) ?? "sql");
          const context = declared
            ? `${selection.taskName} · ${selection.script.path ?? selection.script.nodeId}`
            : definition
              ? `${formatTime(selection.script.createdAt)} · ${selection.script.scriptHash.slice(0, 8)}`
              : `${formatTime(selection.record.startedAt)} · ${selection.record.scriptHash.slice(0, 8)}`;
          return (
            <li key={scriptSelectionKey(selection)}>
              <button
                type="button"
                className="w-full rounded-md px-2 py-2 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => onOpenScript(selection)}
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <FileCode className="size-3.5 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate text-[11px] font-medium">{name}</span>
                  <Badge variant="outline" className="shrink-0 px-1 py-0 text-[9px] uppercase">
                    {language}
                  </Badge>
                </span>
                <span className="mt-1 block truncate pl-5 text-[10px] text-muted-foreground" title={context}>
                  {declared ? context : `${dict.adhocLabel} · ${context}`}
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
