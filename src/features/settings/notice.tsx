import { ErrorNotice } from "@/components/ui/error-notice";
import type { TestOutcome } from "@/lib/generated";

export function Notice({ error, outcome }: { error: string | null; outcome: TestOutcome | null }) {
  return (
    <>
      {error && <ErrorNotice message={error} />}
      {outcome &&
        (outcome.ok ? (
          <div className="rounded-md bg-success/10 px-3 py-2 text-sm text-success">{outcome.detail}</div>
        ) : (
          <ErrorNotice message={outcome.detail} />
        ))}
    </>
  );
}
