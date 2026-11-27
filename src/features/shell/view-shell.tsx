import { useEffect, useState } from "react";

import { useDictionary } from "@/i18n/locale";

const MIN_SIDE = 200;
const MAX_SIDE = 520;
const MIN_INSPECTOR = 320;

/**
 * Three-pane shell for ledger's conversation view: resizable left side, fluid
 * middle, optional resizable right inspector. All panes sit inside a padded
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
  const copy = useDictionary();
  const [sideWidth, setSideWidth] = useState(288);
  const [inspectorWidth, setInspectorWidth] = useState(420);

  // The inspector never exceeds half of the window; a resize can shrink it.
  useEffect(() => {
    const clamp = () => {
      setInspectorWidth((width) => Math.min(width, inspectorLimit()));
    };
    window.addEventListener("resize", clamp);
    return () => window.removeEventListener("resize", clamp);
  }, []);

  return (
    <div className="flex h-full min-h-0 px-2 pb-2">
      {side && (
        <>
          <aside
            style={{ width: sideWidth }}
            className="flex h-full shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm"
          >
            {side}
          </aside>
          <Splitter
            label={copy.shell.resizeLeft}
            onResize={(delta) => setSideWidth((width) => Math.min(Math.max(width + delta, MIN_SIDE), MAX_SIDE))}
          />
        </>
      )}
      <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
        {main}
      </section>
      {inspector && (
        <>
          <Splitter
            label={copy.shell.resizeRight}
            onResize={(delta) =>
              setInspectorWidth((width) => Math.min(Math.max(width - delta, MIN_INSPECTOR), inspectorLimit()))
            }
          />
          <aside
            style={{ width: inspectorWidth }}
            className="flex h-full shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm"
          >
            {inspector}
          </aside>
        </>
      )}
    </div>
  );
}

function inspectorLimit(): number {
  return Math.max(MIN_INSPECTOR, Math.round(window.innerWidth / 2));
}

function Splitter({ label, onResize }: { label: string; onResize: (deltaX: number) => void }) {
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      className="group relative flex w-1 shrink-0 cursor-col-resize touch-none select-none items-stretch justify-center"
      onPointerDown={(event) => {
        event.preventDefault();
        const handle = event.currentTarget;
        handle.setPointerCapture(event.pointerId);
        let last = event.clientX;
        const move = (moveEvent: PointerEvent) => {
          const delta = moveEvent.clientX - last;
          last = moveEvent.clientX;
          if (delta !== 0) {
            onResize(delta);
          }
        };
        const stop = () => {
          handle.removeEventListener("pointermove", move);
          handle.removeEventListener("pointerup", stop);
          handle.removeEventListener("pointercancel", stop);
        };
        handle.addEventListener("pointermove", move);
        handle.addEventListener("pointerup", stop);
        handle.addEventListener("pointercancel", stop);
      }}
    >
      <span className="pointer-events-none absolute inset-y-2 left-1/2 w-px -translate-x-1/2 bg-gradient-to-b from-transparent via-foreground/55 to-transparent opacity-0 transition-opacity group-hover:opacity-100" />
    </div>
  );
}
