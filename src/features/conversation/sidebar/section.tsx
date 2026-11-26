import { useState, type ReactNode } from "react";

import { ChevronRight } from "lucide-react";

/** Collapsible group shared by every sidebar section. */
export function Section({
  title,
  defaultOpen,
  action,
  children,
}: {
  title: string;
  defaultOpen?: boolean;
  action?: ReactNode;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen ?? false);
  return (
    <div>
      <div className="flex items-center">
        <button
          type="button"
          className="flex min-w-0 flex-1 items-center gap-1 px-2 py-1.5 text-xs font-medium text-muted-foreground hover:bg-accent hover:text-foreground"
          onClick={() => setOpen((current) => !current)}
        >
          <ChevronRight className={`size-3 transition-transform ${open ? "rotate-90" : ""}`} />
          <span className="truncate">{title}</span>
        </button>
        {action && <div className="shrink-0">{action}</div>}
      </div>
      {open && <div className="space-y-1 px-1 pb-1">{children}</div>}
    </div>
  );
}
