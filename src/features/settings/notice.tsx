import type { TestOutcome } from "@/lib/generated";

export function Notice({ error, outcome }: { error: string | null; outcome: TestOutcome | null }) {
  return (
    <>
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          {error}
        </div>
      )}
      {outcome && (
        <div
          className={
            outcome.ok
              ? "rounded-md border border-success/40 bg-success/5 px-4 py-3 text-sm text-success"
              : "rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive"
          }
        >
          {outcome.detail}
        </div>
      )}
    </>
  );
}
