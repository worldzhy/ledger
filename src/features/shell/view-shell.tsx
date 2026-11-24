import type { ReactNode } from "react";

/**
 * Three-pane workspace: a context column on the left, the main surface in the
 * middle and an optional inspector on the right. Panes scroll independently so
 * tables and previews can stay side by side.
 */
export function ViewShell({ side, main, inspector }: { side?: ReactNode; main: ReactNode; inspector?: ReactNode }) {
  return (
    <div className="flex h-full min-h-0">
      {side && (
        <aside className="flex w-64 shrink-0 flex-col gap-4 overflow-y-auto border-r bg-card/40 p-4">{side}</aside>
      )}
      <section className="min-w-0 flex-1 overflow-y-auto p-6">{main}</section>
      {inspector && <aside className="w-[420px] shrink-0 overflow-y-auto border-l bg-card/40 p-4">{inspector}</aside>}
    </div>
  );
}
