import { AlertTriangle, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

const TITLES: Record<string, string> = {
  unauthorized: "认证未通过",
  invalid_input: "输入需要补充",
  not_found: "未找到相关内容",
  internal: "内部错误",
  command_failed: "操作失败",
};

type Props = {
  message: string;
  code?: string | null;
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
export function ErrorNotice({ message, code, retryable, variant = "inline", onRetry, onDismiss, className }: Props) {
  if (!message) {
    return null;
  }

  // Errors that cross a text boundary (session state, model replies) arrive as
  // "code: message"; split them so the heading stays meaningful.
  let knownPrefix: string | null = null;
  let body = message;
  const prefixed = /^([a-z_]+):\s+([\s\S]+)$/.exec(message);
  if (prefixed && TITLES[prefixed[1]]) {
    knownPrefix = prefixed[1];
    body = prefixed[2];
  }

  if (variant === "compact") {
    return <p className={cn("break-words text-[11px] leading-relaxed text-destructive", className)}>{body}</p>;
  }

  const title = TITLES[code ?? knownPrefix ?? ""] ?? "操作失败";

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
        <p className="font-medium">{title}</p>
        <p className="break-words">{body}</p>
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
