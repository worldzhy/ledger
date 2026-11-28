import { AlertTriangle, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import { cn } from "@/lib/utils";

type Props = {
  message: string;
  retryable?: boolean;
  variant?: "banner" | "inline" | "compact";
  onRetry?: () => void;
  onDismiss?: () => void;
  className?: string;
};

/**
 * Single presentation for command and runtime errors. `banner` sits at the top
 * of the window, `inline` stays inside a panel, and `compact` fits tool output.
 */
export function ErrorNotice({ message, retryable, variant = "inline", onRetry, onDismiss, className }: Props) {
  const dict = useDictionary().app.errorNotice;

  if (!message) {
    return null;
  }

  if (variant === "compact") {
    return <p className={cn("break-words text-[11px] leading-relaxed text-destructive", className)}>{message}</p>;
  }

  return (
    <div
      role="alert"
      className={cn(
        "pointer-events-auto flex items-start gap-3 text-destructive",
        variant === "banner"
          ? "mx-3 mt-2 rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2.5 text-sm shadow-sm"
          : "rounded-lg border border-destructive/25 bg-destructive/8 px-3 py-2.5 text-sm",
        className,
      )}
    >
      <span className="mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full bg-destructive/15">
        <AlertTriangle className="size-3" />
      </span>
      <div className="min-w-0 flex-1 space-y-0.5">
        <p className="font-medium leading-tight">{dict.title}</p>
        <p className="break-words text-[13px] leading-relaxed text-foreground/80">{message}</p>
        {retryable && <p className="text-xs text-muted-foreground">{dict.retryableHint}</p>}
      </div>
      {onRetry && (
        <Button size="sm" variant="outline" onClick={onRetry}>
          {dict.retry}
        </Button>
      )}
      {onDismiss && (
        <Button
          size="icon"
          variant="ghost"
          className="size-6 shrink-0 rounded-full"
          aria-label={dict.dismissAria}
          onClick={onDismiss}
        >
          <X className="size-3.5" />
        </Button>
      )}
    </div>
  );
}
