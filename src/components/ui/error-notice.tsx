import { AlertTriangle, X } from "lucide-react";

import { Button } from "@/components/ui/button";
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
        "pointer-events-auto flex items-start gap-2 text-destructive",
        variant === "banner"
          ? "w-full border-b border-destructive/40 bg-destructive/5 px-4 py-2 text-sm"
          : "rounded-md bg-destructive/10 px-3 py-2 text-sm",
        className,
      )}
    >
      <AlertTriangle className="mt-0.5 size-4 shrink-0" />
      <div className="min-w-0 flex-1 space-y-0.5">
        <p className="font-medium">操作失败</p>
        <p className="break-words">{message}</p>
        {retryable && <p className="text-xs text-muted-foreground">该操作可以重试。</p>}
      </div>
      {onRetry && (
        <Button size="sm" variant="outline" onClick={onRetry}>
          重试
        </Button>
      )}
      {onDismiss && (
        <Button size="icon" variant="ghost" className="size-6 shrink-0" aria-label="关闭错误提示" onClick={onDismiss}>
          <X className="size-3.5" />
        </Button>
      )}
    </div>
  );
}
