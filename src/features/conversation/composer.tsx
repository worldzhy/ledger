import { Send } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";

export function Composer({
  draft,
  locked,
  hasApprovals,
  onChange,
  onSend,
}: {
  draft: string;
  locked: boolean;
  hasApprovals: boolean;
  onChange: (value: string) => void;
  onSend: () => void;
}) {
  return (
    <div className="space-y-2">
      <Textarea
        value={draft}
        placeholder="例如：用 db.query 统计 sales 表的月度汇总，结果写入工作区"
        disabled={locked}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
            event.preventDefault();
            onSend();
          }
        }}
      />
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>⌘/Ctrl + Enter 发送 · 工具结果只回传路径与结构</span>
        <Button
          size="sm"
          disabled={locked || hasApprovals || draft.trim().length === 0}
          onClick={onSend}
        >
          <Send />
          发送
        </Button>
      </div>
      {hasApprovals && (
        <p className="text-xs text-muted-foreground">
          有待处理的审批请求；处理后会继续本轮执行。
        </p>
      )}
    </div>
  );
}
