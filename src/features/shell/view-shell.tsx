import { useRef, useState } from "react";

import { useDictionary } from "@/i18n/locale";

const MIN_SIDE = 200;
const MIN_MAIN = 400;
const MIN_INSPECTOR = 320;
const SPLITTER_WIDTH = 4;
const SHELL_HORIZONTAL_PADDING = 16;

/**
 * Three-pane shell for ledger's conversation view: resizable left side, fluid
 * middle, optional resizable right inspector. All panes sit inside a padded
 * gap so they render as rounded cards with consistent styling.
 */
export function ViewShell({
  side,
  main,
  inspector,
  inspectorWide = false,
}: {
  side?: React.ReactNode;
  main: React.ReactNode;
  inspector?: React.ReactNode;
  inspectorWide?: boolean;
}) {
  const dict = useDictionary();
  const shell = useRef<HTMLDivElement>(null);
  const [sideWidth, setSideWidth] = useState(288);
  const [inspectorWidths, setInspectorWidths] = useState({ default: 420, dag: 720 });
  const [resizing, setResizing] = useState<"side" | "inspector" | null>(null);
  const inspectorMode = inspectorWide ? "dag" : "default";
  const inspectorWidth = inspectorWidths[inspectorMode];
  const inspectorMaxWidth = side
    ? `calc(100% - ${sideWidth + MIN_MAIN + SPLITTER_WIDTH * 2}px)`
    : `calc(100% - ${MIN_MAIN + SPLITTER_WIDTH}px)`;

  // The left pane needs an upper bound too: without it a wide drag shrinks
  // the main pane below its minimum and invalidates the inspector's max-width.
  function resizeSide(delta: number) {
    const maximum = shell.current
      ? Math.max(
          MIN_SIDE,
          shell.current.clientWidth -
            SHELL_HORIZONTAL_PADDING -
            MIN_MAIN -
            SPLITTER_WIDTH * (inspector ? 2 : 1) -
            (inspector ? inspectorWidth : 0),
        )
      : Number.POSITIVE_INFINITY;
    setSideWidth((width) => Math.min(maximum, Math.max(MIN_SIDE, width + delta)));
  }

  function resizeInspector(delta: number) {
    const available = shell.current
      ? shell.current.clientWidth -
        SHELL_HORIZONTAL_PADDING -
        (side ? sideWidth + SPLITTER_WIDTH * 2 : SPLITTER_WIDTH) -
        MIN_MAIN
      : Number.POSITIVE_INFINITY;
    const maximum = Math.max(0, available);
    const minimum = Math.min(MIN_INSPECTOR, maximum);
    setInspectorWidths((widths) => ({
      ...widths,
      [inspectorMode]: Math.min(maximum, Math.max(minimum, widths[inspectorMode] - delta)),
    }));
  }

  return (
    <div ref={shell} className="flex h-full min-h-0 px-2 pb-2">
      {side && (
        <>
          <aside
            style={{ width: sideWidth }}
            className="flex h-full shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm"
          >
            {side}
          </aside>
          <Splitter
            label={dict.shell.resizeLeft}
            onResizeStart={() => setResizing("side")}
            onResize={resizeSide}
            onResizeEnd={() => setResizing(null)}
          />
        </>
      )}
      <section className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
        {main}
      </section>
      {inspector && (
        <>
          <Splitter
            label={dict.shell.resizeRight}
            onResizeStart={() => setResizing("inspector")}
            onResize={resizeInspector}
            onResizeEnd={() => setResizing(null)}
          />
          <aside
            data-testid="inspector"
            data-width-mode={inspectorMode}
            style={{ width: inspectorWidth, maxWidth: inspectorMaxWidth }}
            className={`flex h-full shrink-0 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm ${
              resizing === "inspector" ? "" : "transition-[width] duration-200 ease-out"
            }`}
          >
            {inspector}
          </aside>
        </>
      )}
    </div>
  );
}

function Splitter({
  label,
  onResizeStart,
  onResize,
  onResizeEnd,
}: {
  label: string;
  onResizeStart: () => void;
  onResize: (deltaX: number) => void;
  onResizeEnd: () => void;
}) {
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
        onResizeStart();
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
          onResizeEnd();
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
