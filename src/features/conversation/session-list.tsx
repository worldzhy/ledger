import { MessageSquarePlus } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { ConversationSummary } from "@/lib/generated";
import { formatTime } from "@/lib/labels";

export function SessionList({
  sessions,
  activeId,
  loading,
  locked,
  onCreate,
  onOpen,
}: {
  sessions: ConversationSummary[];
  activeId: string | null;
  loading: boolean;
  locked: boolean;
  onCreate: () => void;
  onOpen: (sessionId: string) => void;
}) {
  return (
    <Card className="h-fit">
      <CardHeader className="space-y-2">
        <CardTitle className="text-sm">会话</CardTitle>
        <Button
          size="sm"
          variant="outline"
          disabled={locked}
          onClick={onCreate}
        >
          <MessageSquarePlus />
          新建会话
        </Button>
      </CardHeader>
      <CardContent className="space-y-1">
        {loading && <p className="text-xs text-muted-foreground">正在读取…</p>}
        {!loading && sessions.length === 0 && (
          <p className="text-xs text-muted-foreground">还没有会话。</p>
        )}
        {sessions.map((session) => (
          <button
            key={session.id}
            type="button"
            className={
              session.id === activeId
                ? "w-full rounded-md bg-accent px-2 py-2 text-left text-xs text-accent-foreground"
                : "w-full rounded-md px-2 py-2 text-left text-xs hover:bg-accent"
            }
            disabled={locked}
            onClick={() => onOpen(session.id)}
          >
            <span className="block truncate font-medium">{session.title}</span>
            <span className="block text-muted-foreground">
              {formatTime(session.updatedAt)} · {session.messageCount} 条
            </span>
          </button>
        ))}
      </CardContent>
    </Card>
  );
}
