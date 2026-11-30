import { useEffect, useRef, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../api";
import { usePanel } from "../panelStore";
import { useStore } from "../store";
import type { Thread } from "../types";

/** The agent's draft for a thread, unless it has already been posted. */
function pendingDraft(thread: Thread, answered: string[]): string {
  const draft = thread.draft?.trim() ?? "";
  if (!draft || thread.resolved || answered.includes(thread.id)) return "";
  return thread.comments.some((c) => c.body.trim() === draft) ? "" : draft;
}

/** A GitHub review thread: what was said, and a reply to send back. */
export function ThreadCard(props: { ownerId: string; thread: Thread; agentName: string; showPlace?: boolean }) {
  const { ownerId, thread, agentName, showPlace } = props;
  const answered = usePanel((s) => s.answered);
  const draft = pendingDraft(thread, answered);
  const [open, setOpen] = useState(!thread.resolved);
  const [text, setText] = useState(draft);
  const [sending, setSending] = useState<"reply" | "resolve" | null>(null);
  const edited = useRef(false);

  // A draft can arrive after the card is shown; adopt it unless the user
  // has started writing their own reply.
  useEffect(() => {
    if (!edited.current) setText(draft);
  }, [draft]);

  const send = async (resolve: boolean) => {
    setSending(resolve ? "resolve" : "reply");
    try {
      await api.replyToThread(ownerId, thread.id, text.trim(), resolve);
      usePanel.getState().markAnswered(thread.id);
      edited.current = false;
      setText("");
      await usePanel.getState().loadThreads(ownerId);
    } catch (e) {
      useStore.getState().reportError(e);
    } finally {
      setSending(null);
    }
  };

  const first = thread.comments[0];
  const place = thread.line ? `${thread.path}:${thread.line}` : thread.path;
  const fromAgent = draft !== "" && text === draft;

  if (!open) {
    return (
      <button className="thread folded" onClick={() => setOpen(true)}>
        <span className="thread-state">Resolved</span>
        <span className="thread-excerpt">
          {showPlace && <span className="thread-place">{place} </span>}
          {first ? `${first.author}: ${first.body}` : ""}
        </span>
      </button>
    );
  }

  return (
    <div className={`thread${thread.resolved ? " resolved" : ""}`}>
      {(showPlace || thread.resolved || thread.outdated) && (
        <div className="thread-meta">
          {showPlace && <span className="thread-place">{place}</span>}
          {thread.outdated && <span className="thread-state">Outdated</span>}
          {thread.resolved && (
            <button className="thread-state" onClick={() => setOpen(false)} title="Fold this thread">
              Resolved
            </button>
          )}
        </div>
      )}
      {thread.comments.map((comment, i) => (
        <div key={i} className="thread-comment">
          <strong>{comment.author}</strong>
          <div className="prose">
            <Markdown remarkPlugins={[remarkGfm]}>{comment.body}</Markdown>
          </div>
        </div>
      ))}
      {!thread.resolved && (
        <>
          {fromAgent && <span className="thread-drafted">Drafted by {agentName}. Edit it, or send it as it is.</span>}
          <textarea
            rows={text ? Math.min(6, Math.max(2, text.split("\n").length + 1)) : 1}
            aria-label={`Reply to ${first?.author ?? "this thread"}`}
            placeholder="Reply on GitHub…"
            value={text}
            onChange={(e) => {
              edited.current = true;
              setText(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && text.trim()) void send(false);
            }}
          />
          <div className="comment-actions">
            <button className="button small" disabled={sending !== null} onClick={() => send(true)}>
              {sending === "resolve" ? "Resolving…" : text.trim() ? "Reply and resolve" : "Resolve"}
            </button>
            <button className="button primary small" disabled={sending !== null || !text.trim()} onClick={() => send(false)}>
              {sending === "reply" ? "Replying…" : "Reply"}
            </button>
          </div>
        </>
      )}
    </div>
  );
}
