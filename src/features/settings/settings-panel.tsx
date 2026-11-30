import { X } from "lucide-react";

import { Button } from "@/components/ui/button";

export type SettingsTabItem = {
  id: string;
  label: string;
};

type Props = {
  title: string;
  icon?: React.ReactNode;
  closeLabel: string;
  disabled: boolean;
  onClose: () => void;
  /**
   * Inner section tabs. Empty list renders no nav row — the panel then just
   * shows `children` directly (e.g. system sections opened from the menu).
   */
  tabs?: SettingsTabItem[];
  /** Active tab id when `tabs` is non-empty. */
  activeTab?: string;
  onSelectTab?: (id: string) => void;
  children: React.ReactNode;
};

/**
 * Shared chrome for the settings surface: header (icon + title + close),
 * optional inner tab bar, and scrollable content. The panel is agnostic to
 * whether it is hosting project settings, a system section, or anything else
 * — it renders whatever tabs list it receives (zero or many) and hands the
 * caller full control of the content.
 */
export function SettingsPanel({
  title,
  icon,
  closeLabel,
  disabled,
  onClose,
  tabs = [],
  activeTab,
  onSelectTab,
  children,
}: Props) {
  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border bg-card/70 shadow-sm">
      <header className="flex h-10 shrink-0 items-center justify-between gap-3 border-b px-3">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          {icon && <span className="text-muted-foreground">{icon}</span>}
          {title}
        </div>
        <Button
          size="icon"
          variant="ghost"
          className="h-7 w-7"
          title={closeLabel}
          aria-label={closeLabel}
          disabled={disabled}
          onClick={onClose}
        >
          <X className="size-3.5" />
        </Button>
      </header>

      {tabs.length > 0 && (
        <nav className="flex shrink-0 items-center gap-1 border-b px-2 py-1.5">
          {tabs.map((tab) => (
            <Button
              key={tab.id}
              size="sm"
              variant={activeTab === tab.id ? "secondary" : "ghost"}
              className="h-7 px-2 text-xs"
              disabled={disabled}
              onClick={() => onSelectTab?.(tab.id)}
            >
              {tab.label}
            </Button>
          ))}
        </nav>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto p-6">{children}</div>
    </section>
  );
}
