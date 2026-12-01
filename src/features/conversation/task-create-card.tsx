import { useState } from "react";
import { CheckCircle2, Loader2, Sparkles } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";
import { api, commandError } from "@/lib/api";
import type { ConversationSession } from "@/lib/generated";

/**
 * In-flow guided create card rendered as the first message of a freshly
 * created session. Two templates:
 *
 * - "analysis" → AI runs the one-line goal inside the linked session.
 * - "restore"  → minimal picker (backupId + optional connectionId) that
 *   calls `restoreCreateTask` to materialize a restore task.
 *
 * On submit, `api.createTask` is invoked with the goal as the task name,
 * the new session's id, and the chosen template — then `onTasksChanged`
 * refreshes the left task list.
 */
export function TaskCreateCard({
  session,
  onTasksChanged,
}: {
  session: ConversationSession;
  onTasksChanged: () => void;
}) {
  const dict = useDictionary().run.taskCreate;
  const [template, setTemplate] = useState<"analysis" | "restore">("analysis");
  const [goal, setGoal] = useState("");
  const [backupId, setBackupId] = useState("");
  const [connectionId, setConnectionId] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [done, setDone] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit() {
    if (done) {
      return;
    }
    const name = goal.trim();
    if (name.length === 0) {
      setError(dict.missingGoal);
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      if (template === "restore") {
        const id = backupId.trim();
        if (!id) {
          setError(dict.backupIdPlaceholder);
          return;
        }
        const conn = connectionId.trim();
        await api.restoreCreateTask(id, conn.length > 0 ? conn : null);
      }
      await api.createTask(name, session.id, template);
      setDone(true);
      onTasksChanged();
    } catch (caught) {
      setError(commandError(caught).message);
    } finally {
      setSubmitting(false);
    }
  }

  if (done) {
    return (
      <div
        className="mx-auto max-w-lg rounded-md border bg-card/80 p-4 text-sm shadow-sm"
        data-testid="task-create-card"
      >
        <p className="flex items-center gap-2 text-success">
          <CheckCircle2 className="size-4" />
          {dict.success}
        </p>
      </div>
    );
  }

  return (
    <div className="mx-auto max-w-lg rounded-md border bg-card/80 p-4 text-sm shadow-sm" data-testid="task-create-card">
      <div className="mb-3 flex items-center gap-2">
        <Sparkles className="size-4 text-primary" />
        <h3 className="font-medium">{dict.title}</h3>
      </div>

      <div className="space-y-3">
        <div className="grid grid-cols-2 gap-2">
          <TemplateButton
            active={template === "analysis"}
            title={dict.templateAnalysis}
            description={dict.templateAnalysisDescription}
            onClick={() => setTemplate("analysis")}
          />
          <TemplateButton
            active={template === "restore"}
            title={dict.templateRestore}
            description={dict.templateRestoreDescription}
            onClick={() => setTemplate("restore")}
          />
        </div>

        {template === "restore" && (
          <div className="space-y-2 rounded border bg-background/60 p-2">
            <label className="block text-[11px] text-muted-foreground">{dict.backupIdLabel}</label>
            <input
              className="h-8 w-full rounded border border-input bg-transparent px-2 text-xs"
              value={backupId}
              placeholder={dict.backupIdPlaceholder}
              onChange={(event) => setBackupId(event.target.value)}
            />
            <label className="block text-[11px] text-muted-foreground">{dict.connectionIdLabel}</label>
            <input
              className="h-8 w-full rounded border border-input bg-transparent px-2 text-xs"
              value={connectionId}
              placeholder={dict.connectionIdPlaceholder}
              onChange={(event) => setConnectionId(event.target.value)}
            />
          </div>
        )}

        <div className="space-y-1">
          <label className="block text-[11px] text-muted-foreground">{dict.goalLabel}</label>
          <Textarea
            value={goal}
            placeholder={dict.goalPlaceholder}
            onChange={(event) => setGoal(event.target.value)}
            rows={3}
          />
        </div>

        {error && <p className="text-xs text-destructive">{error}</p>}

        <div className="flex justify-end">
          <Button size="sm" disabled={submitting} onClick={() => void submit()}>
            {submitting ? <Loader2 className="size-3 animate-spin" /> : null}
            {submitting ? dict.creating : dict.submit}
          </Button>
        </div>
      </div>
    </div>
  );
}

function TemplateButton({
  active,
  title,
  description,
  onClick,
}: {
  active: boolean;
  title: string;
  description: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={`rounded border p-2 text-left transition-colors ${
        active ? "border-primary/50 bg-primary/10" : "border-border bg-background/60 hover:bg-accent/40"
      }`}
    >
      <p className="text-xs font-medium">{title}</p>
      <p className="mt-0.5 text-[10px] text-muted-foreground">{description}</p>
    </button>
  );
}
