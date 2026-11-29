import * as React from "react";

import { cn } from "@/lib/utils";

/**
 * Lightweight CSS-only tooltip for icon-only buttons. Replaces the native
 * `title` attribute whose hover delay (~1.5s) is uncontrollable. Appears
 * ~300ms after hover via transition-delay and fades out immediately on leave.
 *
 * Position: anchored below the trigger, horizontally centered. Overflow beyond
 * the trigger's parent is accepted; tooltips live inside h-10 headers so the
 * rounded card clip rarely matters.
 */
export function Tooltip({
  label,
  children,
  side = "bottom",
  className,
}: {
  label: string;
  children: React.ReactNode;
  side?: "bottom" | "top";
  className?: string;
}) {
  return (
    <div className={cn("group/tooltip relative inline-flex", className)}>
      {children}
      <div
        role="tooltip"
        className={cn(
          "pointer-events-none absolute left-1/2 z-50 -translate-x-1/2 whitespace-nowrap rounded-md bg-popover px-2 py-1 text-[10px] text-popover-foreground opacity-0 shadow-md ring-1 ring-border",
          "transition-opacity duration-150 [transition-delay:300ms] group-hover/tooltip:opacity-100",
          side === "bottom" ? "top-full mt-1.5" : "bottom-full mb-1.5",
        )}
      >
        {label}
      </div>
    </div>
  );
}
