import { useCallback, useEffect, useState, type RefObject } from "react";

import type { ApprovalRequest, ConversationSession, ConversationSummary } from "@/lib/generated";
import { api, errorMessage } from "@/lib/api";

type SessionListOptions = {
  /** The active workspace; sessions only exist per workspace. */
  projectDir: string | null;
  /** Last opened session id, kept across workspace switches. */
  activeId: RefObject<string | null>;
  onOpen: (session: ConversationSession, pending: ApprovalRequest[]) => void;
  onEmpty: () => void;
  onError: (message: string | null) => void;
};

/**
 * Session list for the active project plus the initial load: restores the last
 * session when it still exists, otherwise opens the first one. With no workspace
 * selected the backend has no session store, so the list stays empty instead of
 * letting the initial fetch surface a "select a workspace first" error.
 */
export function useSessionList({ projectDir, activeId, onOpen, onEmpty, onError }: SessionListOptions) {
  const [sessions, setSessions] = useState<ConversationSummary[]>([]);
  const [loading, setLoading] = useState(true);

  const listSessions = useCallback(() => api.listSessions(), []);

  const refresh = useCallback(async () => {
    try {
      setSessions(await listSessions());
    } catch (caught) {
      onError(errorMessage(caught));
    }
  }, [listSessions, onError]);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      setLoading(true);
      if (!projectDir) {
        setSessions([]);
        if (!cancelled) {
          onEmpty();
        }
        if (!cancelled) {
          setLoading(false);
        }
        return;
      }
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
        const session = await api.loadSession(summary.id);
        const pending = await api.pendingApprovals(summary.id);
        if (!cancelled) {
          onOpen(session, pending);
        }
      } catch (caught) {
        if (!cancelled) {
          onError(errorMessage(caught));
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
  }, [projectDir, listSessions, onOpen, onEmpty, onError, activeId]);

  return { sessions, loading, refresh };
}
