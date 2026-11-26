import { useState } from "react";

import { MoreVertical, Pencil, Pin, PinOff } from "lucide-react";

import type { ConversationSummary } from "@/lib/generated";

export type SessionListProps = {
  sessions: ConversationSummary[];
  activeSessionId: string | null;
  loading: boolean;
  busy: boolean;
  onOpenSession: (session: ConversationSummary) => void;
  onRename: (sessionId: string, title: string) => void;
  onTogglePinned: (sessionId: string) => void;
};

export function SessionList({
  sessions,
  activeSessionId,
  loading,
  busy,
  onOpenSession,
  onRename,
  onTogglePinned,
}: SessionListProps) {
  if (loading) return <p className="text-[11px] text-muted-foreground">正在读取会话…</p>;
  if (sessions.length === 0) {
    return <p className="px-2 py-1 text-[11px] text-muted-foreground">还没有会话，点击上方"新建"开始。</p>;
  }

  const pinned = sessions.filter((s) => s.pinned);
  const unpinned = sessions.filter((s) => !s.pinned);

  return (
    <div className="space-y-2">
      {pinned.length > 0 && (
        <div className="space-y-0.5">
          <p className="px-2 py-0.5 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/70">置顶</p>
          {pinned.map((session) => (
            <SessionRow
              key={session.id}
              session={session}
              active={activeSessionId === session.id}
              busy={busy}
              onOpen={() => onOpenSession(session)}
              onRename={(title) => onRename(session.id, title)}
              onTogglePinned={() => onTogglePinned(session.id)}
            />
          ))}
        </div>
      )}
      {unpinned.length > 0 && (
        <div className="space-y-0.5">
          {pinned.length > 0 && (
            <p className="px-2 py-0.5 text-[10px] font-medium uppercase tracking-wider text-muted-foreground/70">
              最近
            </p>
          )}
          {unpinned.map((session) => (
            <SessionRow
              key={session.id}
              session={session}
              active={activeSessionId === session.id}
              busy={busy}
              onOpen={() => onOpenSession(session)}
              onRename={(title) => onRename(session.id, title)}
              onTogglePinned={() => onTogglePinned(session.id)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function SessionRow({
  session,
  active,
  busy,
  onOpen,
  onRename,
  onTogglePinned,
}: {
  session: ConversationSummary;
  active: boolean;
  busy: boolean;
  onOpen: () => void;
  onRename: (title: string) => void;
  onTogglePinned: () => void;
}) {
  const [menuOpen, setMenuOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(session.title);

  function startRename() {
    setDraft(session.title);
    setMenuOpen(false);
    setEditing(true);
  }

  function commitRename() {
    const trimmed = draft.trim();
    if (trimmed && trimmed !== session.title) {
      onRename(trimmed);
    }
    setEditing(false);
  }

  return (
    <div
      className={`relative group flex items-center gap-1 rounded-md px-2 py-1 text-left hover:bg-accent ${active ? "bg-accent" : ""}`}
    >
      <button type="button" className="min-w-0 flex-1" onClick={onOpen}>
        {editing ? (
          <input
            autoFocus
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={commitRename}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitRename();
              if (e.key === "Escape") setEditing(false);
            }}
            className="h-6 w-full rounded border border-input bg-background px-1 text-[11px] focus:outline-none focus:ring-1 focus:ring-ring"
            onClick={(e) => e.stopPropagation()}
          />
        ) : (
          <>
            <div className="flex items-center gap-1">
              {session.pinned && <Pin className="size-2.5 shrink-0 text-muted-foreground" />}
              <span className="block truncate text-[11px]">{session.title || "(空会话)"}</span>
            </div>
          </>
        )}
      </button>

      {!editing && (
        <button
          type="button"
          title="会话操作"
          aria-label="会话操作"
          disabled={busy}
          onClick={(e) => {
            e.stopPropagation();
            setMenuOpen((current) => !current);
          }}
          className={`h-6 w-6 shrink-0 rounded p-1 text-muted-foreground hover:bg-accent-foreground/10 hover:text-foreground ${menuOpen ? "bg-accent-foreground/10 text-foreground" : "opacity-0 group-hover:opacity-100"}`}
        >
          <MoreVertical className="size-4" />
        </button>
      )}

      {menuOpen && (
        <SessionRowMenu
          pinned={session.pinned}
          onClose={() => setMenuOpen(false)}
          onRename={startRename}
          onTogglePinned={onTogglePinned}
        />
      )}
    </div>
  );
}

type SessionRowMenuProps = {
  pinned: boolean;
  onClose: () => void;
  onRename: () => void;
  onTogglePinned: () => void;
};

function SessionRowMenu({ pinned, onClose, onRename, onTogglePinned }: SessionRowMenuProps) {
  return (
    <div className="absolute right-1 top-full z-50 mt-1 w-36 rounded-md border bg-popover p-0.5 shadow-md" role="menu">
      <button
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-[11px] hover:bg-accent"
        onClick={() => {
          onClose();
          onRename();
        }}
      >
        <Pencil className="size-3" />
        重命名
      </button>
      <button
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-[11px] hover:bg-accent"
        onClick={() => {
          onClose();
          onTogglePinned();
        }}
      >
        {pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
        {pinned ? "取消置顶" : "置顶会话"}
      </button>
    </div>
  );
}
