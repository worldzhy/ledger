import { useCallback, useEffect, useState, type RefObject } from "react";

import type { ApprovalRequest, ConversationSession, ConversationSummary } from "@/lib/generated";
import { api } from "@/lib/api";

type SessionListOptions = {
  workspace: string | null;
  /** Last opened session id, kept across workspace switches. */
  activeId: RefObject<string | null>;
  onOpen: (session: ConversationSession, pending: ApprovalRequest[]) => void;
  onEmpty: () => void;
  onError: (message: string | null) => void;
};

/**
 * Session list for the current scope plus the initial load: restores the last
 * session when it still exists, otherwise opens the first one.
 */
export function useSessionList({ workspace, activeId, onOpen, onEmpty, onError }: SessionListOptions) {
  const [sessions, setSessions] = useState<ConversationSummary[]>([]);
  const [loading, setLoading] = useState(true);

  const listSessions = useCallback(() => api.listSessions(workspace ? "project" : "temporary"), [workspace]);

  const refresh = useCallback(async () => {
    try {
      setSessions(await listSessions());
    } catch (caught) {
      onError(String(caught));
    }
  }, [listSessions, onError]);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      setLoading(true);
      try {
        const list = await listSessions();
        if (cancelled) {
          return;
        }
        setSessions(list);
        const summary = list.find((item) => item.id === activeId.current) ?? list[0];
        if (!summary) {
          onEmpty();
          return;
        }
        const session = await api.loadSession(summary.id, summary.scope);
        const pending = await api.pendingApprovals(summary.id);
        if (!cancelled) {
          onOpen(session, pending);
        }
      } catch (caught) {
        if (!cancelled) {
          onError(String(caught));
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [listSessions, onOpen, onEmpty, onError, activeId]);

  return { sessions, loading, refresh };
}
