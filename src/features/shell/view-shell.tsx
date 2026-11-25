/**
 * Three-pane shell for ledger's conversation view: fixed left side, fluid
 * middle, optional right inspector. All three panes sit inside a padded
 * gap so they render as rounded cards with consistent styling.
 */
export function ViewShell({
  side,
  main,
  inspector,
}: {
  side?: React.ReactNode;
  main: React.ReactNode;
  inspector?: React.ReactNode;
}) {
  return (
    <div className="flex h-full min-h-0 gap-3 p-3">
      {side && (
        <aside className="flex h-full w-72 shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
          {side}
        </aside>
      )}
      <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
        {main}
      </section>
      {inspector && (
        <aside className="flex h-full w-[420px] shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
          {inspector}
        </aside>
      )}
    </div>
  );
}
