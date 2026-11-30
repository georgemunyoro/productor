import { confirm } from "@tauri-apps/plugin-dialog";
import { memo, useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { highlightLine, languageFor } from "../highlight";
import { showsLine, type DiffFile, type DiffLine } from "../diff";
import { usePanel, type ReviewComment } from "../panelStore";
import { useStore, workspaceStatus } from "../store";
import { AGENT_NAMES, type Thread, type Verdict, type Workspace } from "../types";
import { ThreadCard } from "./ThreadCard";

const NO_COMMENTS: ReviewComment[] = [];
const NO_THREADS: Thread[] = [];

const sideOf = (thread: Thread) => (thread.side === "LEFT" ? "old" : "new");
const LARGE_FILE_LINES = 800;

export function DiffPanel({ workspace }: { workspace: Workspace }) {
  const diff = usePanel((s) => s.diffs[workspace.id]);
  const comments = usePanel((s) => s.comments[workspace.id]) ?? NO_COMMENTS;
  const chatId = useStore((s) => s.selectedChatIds[workspace.id]);
  const agent = useStore((s) => s.chats.find((c) => c.id === chatId)?.agent ?? "claude");
  const status = useStore((s) => workspaceStatus(workspace.id, s.chats, s.statuses));
  const pr = useStore((s) => s.prs[workspace.id]);
  const threads = usePanel((s) => s.threads[workspace.id]) ?? NO_THREADS;
  const { loadDiff, loadThreads, sendReview } = usePanel.getState();

  // Reload when the panel opens and whenever an agent in the workspace
  // starts or finishes a turn.
  useEffect(() => {
    void loadDiff(workspace.id);
  }, [workspace.id, status, loadDiff]);

  // Threads change when someone comments, when a push outdates them and
  // when the agent finishes a turn that drafted replies.
  const prKey = pr ? `${pr.number}:${pr.headSha}:${pr.unresolvedThreads.join()}` : "";
  useEffect(() => {
    if (prKey) void loadThreads(workspace.id);
  }, [workspace.id, prKey, status, loadThreads]);

  const files = diff?.files ?? [];
  // Threads on lines this diff does not show are listed above it instead.
  const elsewhere = useMemo(
    () =>
      threads.filter((t) => {
        const file = files.find((f) => f.path === t.path);
        return !file || t.line === null || !showsLine(file, sideOf(t), t.line);
      }),
    [threads, files],
  );
  const [reviewing, setReviewing] = useState(false);
  const uncommitted = diff?.uncommitted ?? [];
  const [committing, setCommitting] = useState(false);
  const [message, setMessage] = useState("");
  const [working, setWorking] = useState<"commit" | "push" | "discard" | null>(null);
  const { reportError } = useStore.getState();

  /** Runs a git action, then reloads the diff; resolves to whether it worked. */
  const run = async (kind: "commit" | "push" | "discard", action: () => Promise<void>) => {
    setWorking(kind);
    try {
      await action();
      return true;
    } catch (e) {
      reportError(e);
      return false;
    } finally {
      setWorking(null);
      void loadDiff(workspace.id);
    }
  };

  const discard = async (path: string) => {
    const ok = await confirm(
      `Uncommitted changes to ${path} will be thrown away. If the file was never committed, it is deleted. This cannot be undone.`,
      { title: "Discard changes?", kind: "warning", okLabel: "Discard" },
    );
    if (ok) await run("discard", () => api.discardFile(workspace.id, path));
  };
  const additions = files.reduce((n, f) => n + f.additions, 0);
  const deletions = files.reduce((n, f) => n + f.deletions, 0);

  return (
    <div className="panel-body">
      <div className="panel-toolbar">
        <span className="panel-summary">
          {files.length === 0
            ? diff?.loading
              ? "Loading…"
              : "No changes"
            : `${files.length} file${files.length === 1 ? "" : "s"} changed`}
          {files.length > 0 && (
            <>
              <span className="stat-add"> +{additions}</span>
              <span className="stat-del"> −{deletions}</span>
            </>
          )}
        </span>
        {comments.length > 0 && chatId && (
          <button
            className="button primary small"
            disabled={status !== "idle"}
            title={status !== "idle" ? "Wait for the agent to finish its turn" : undefined}
            onClick={() => sendReview(workspace.id, chatId)}
          >
            Send {comments.length} comment{comments.length === 1 ? "" : "s"} to{" "}
            {AGENT_NAMES[agent]}
          </button>
        )}
        {pr && workspace.linkedPr && (
          <button
            className="button small"
            title="Post your verdict and line comments to the pull request"
            onClick={() => setReviewing(!reviewing)}
          >
            Review…
          </button>
        )}
        <button
          className="button small"
          disabled={uncommitted.length === 0 || working !== null}
          title={
            uncommitted.length === 0
              ? "Nothing uncommitted"
              : `Commit ${uncommitted.length} changed file${uncommitted.length === 1 ? "" : "s"}`
          }
          onClick={() => setCommitting(!committing)}
        >
          Commit…
        </button>
        <button
          className="button small"
          disabled={working !== null || diff?.unpushed === 0}
          title={
            diff?.unpushed === 0
              ? "Everything committed is already pushed"
              : diff?.unpushed
                ? `Push ${diff.unpushed} commit${diff.unpushed === 1 ? "" : "s"}`
                : "Push this branch for the first time"
          }
          onClick={() => run("push", () => api.pushWorkspace(workspace.id))}
        >
          {working === "push" ? "Pushing…" : "Push"}
        </button>
        <button className="button small" disabled={diff?.loading} onClick={() => loadDiff(workspace.id)}>
          Refresh
        </button>
      </div>
      {committing && (
        <form
          className="script-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!message.trim()) return;
            void run("commit", () => api.commitWorkspace(workspace.id, message)).then((ok) => {
              if (!ok) return;
              setMessage("");
              setCommitting(false);
            });
          }}
        >
          <input
            autoFocus
            aria-label="Commit message"
            placeholder="Commit message"
            value={message}
            onChange={(e) => setMessage(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && setCommitting(false)}
          />
          <button type="submit" className="button primary small" disabled={!message.trim() || working !== null}>
            {working === "commit" ? "Committing…" : "Commit all"}
          </button>
        </form>
      )}
      {reviewing && pr && (
        <ReviewForm workspaceId={workspace.id} number={pr.number} comments={comments} onDone={() => setReviewing(false)} />
      )}
      <div className="diff-scroll">
        {diff?.error && <p className="panel-error">{diff.error}</p>}
        {elsewhere.length > 0 && (
          <section className="threads-elsewhere">
            <h3>Review threads on lines not shown below</h3>
            {elsewhere.map((thread) => (
              <ThreadCard key={thread.id} ownerId={workspace.id} thread={thread} agentName={AGENT_NAMES[agent]} showPlace />
            ))}
          </section>
        )}
        {!diff?.error && files.length === 0 && !diff?.loading && (
          <p className="panel-empty">
            Changes this workspace makes relative to its base branch will appear here.
          </p>
        )}
        {files.map((file) => (
          <FileDiff
            key={file.path}
            file={file}
            workspaceId={workspace.id}
            comments={comments.filter((c) => c.path === file.path)}
            threads={threads.filter((t) => t.path === file.path && !elsewhere.includes(t))}
            agentName={AGENT_NAMES[agent]}
            onDiscard={uncommitted.includes(file.path) ? () => discard(file.path) : undefined}
          />
        ))}
      </div>
    </div>
  );
}

const FileDiff = memo(function FileDiff(props: {
  file: DiffFile;
  workspaceId: string;
  comments: ReviewComment[];
  /** GitHub review threads on lines this diff shows. */
  threads: Thread[];
  agentName: string;
  /** Present when the file has uncommitted changes to throw away. */
  onDiscard?: () => void;
}) {
  const { file, workspaceId, comments, threads, agentName, onDiscard } = props;
  const language = useMemo(() => languageFor(file.path), [file.path]);
  const lineCount = file.hunks.reduce((n, h) => n + h.lines.length, 0);
  const [open, setOpen] = useState(lineCount <= LARGE_FILE_LINES);
  const [draftAt, setDraftAt] = useState<string | null>(null);
  const { addComment, removeComment } = usePanel.getState();

  return (
    <section className="diff-file">
      <div className="diff-file-header">
        <button className="diff-file-toggle" onClick={() => setOpen(!open)} aria-expanded={open}>
          <span className="chevron" aria-hidden />
          <span className="diff-path">
            {file.oldPath && file.status === "renamed" ? `${file.oldPath} → ` : ""}
            {file.path}
          </span>
          {file.status !== "modified" && <span className={`badge ${file.status}`}>{file.status}</span>}
          <span className="stat-add">+{file.additions}</span>
          <span className="stat-del">−{file.deletions}</span>
        </button>
        {onDiscard && (
          <button className="button small" title="Throw away this file's uncommitted changes" onClick={onDiscard}>
            Discard
          </button>
        )}
      </div>
      {open && file.binary && <p className="panel-empty">Binary file</p>}
      {open && !file.binary && file.hunks.length === 0 && (
        <p className="panel-empty">No content changes</p>
      )}
      {open &&
        file.hunks.map((hunk, h) => (
          <div key={h} className="hunk">
            <div className="hunk-header">{hunk.header}</div>
            {hunk.lines.map((line, i) => {
              const side = line.kind === "del" ? "old" : "new";
              const number = (side === "old" ? line.oldNo : line.newNo) ?? 0;
              const key = `${side}:${number}`;
              const here = comments.filter((c) => c.side === side && c.line === number);
              return (
                <div key={i}>
                  <DiffRow line={line} language={language} onComment={() => setDraftAt(key)} />
                  {threads
                    .filter((t) => sideOf(t) === side && t.line === number)
                    .map((t) => (
                      <ThreadCard key={t.id} ownerId={workspaceId} thread={t} agentName={agentName} />
                    ))}
                  {here.map((c) => (
                    <div key={c.id} className="comment">
                      <span className="comment-text">{c.text}</span>
                      <button
                        className="icon-button"
                        title="Delete comment"
                        onClick={() => removeComment(workspaceId, c.id)}
                      >
                        ×
                      </button>
                    </div>
                  ))}
                  {draftAt === key && (
                    <CommentDraft
                      onCancel={() => setDraftAt(null)}
                      onSave={(text) => {
                        addComment(workspaceId, {
                          path: file.path,
                          line: number,
                          side,
                          lineText: line.text,
                          text,
                        });
                        setDraftAt(null);
                      }}
                    />
                  )}
                </div>
              );
            })}
          </div>
        ))}
    </section>
  );
});

const DiffRow = memo(function DiffRow(props: { line: DiffLine; language?: string; onComment: () => void }) {
  const { line, language, onComment } = props;
  const html = useMemo(() => highlightLine(line.text, language), [line.text, language]);
  return (
    <div className={`diff-row ${line.kind}`}>
      <span className="line-no">{line.oldNo ?? ""}</span>
      <span className="line-no">{line.newNo ?? ""}</span>
      <button className="add-comment" title="Comment on this line" onClick={onComment}>
        +
      </button>
      {/* highlightLine escapes the text, so this is markup we made ourselves. */}
      <span className="line-text hljs" dangerouslySetInnerHTML={{ __html: html || " " }} />
    </div>
  );
});

/** Posts a review of the pull request to GitHub, with the line comments made here. */
function ReviewForm(props: { workspaceId: string; number: number; comments: ReviewComment[]; onDone: () => void }) {
  const { workspaceId, number, comments, onDone } = props;
  const [body, setBody] = useState("");
  const [verdict, setVerdict] = useState<Verdict>("comment");
  const [sending, setSending] = useState(false);
  const empty = verdict !== "approve" && !body.trim() && comments.length === 0;

  const submit = async () => {
    setSending(true);
    try {
      const lines = comments.map((c) => ({ path: c.path, line: c.line, side: c.side, body: c.text }));
      await api.submitReview(workspaceId, verdict, body.trim(), lines);
      usePanel.getState().clearComments(workspaceId);
      void usePanel.getState().loadThreads(workspaceId);
      onDone();
    } catch (e) {
      useStore.getState().reportError(e);
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="review-form">
      <textarea
        autoFocus
        rows={3}
        aria-label="Review summary"
        placeholder={`What do you think of #${number}?`}
        value={body}
        onChange={(e) => setBody(e.target.value)}
        onKeyDown={(e) => e.key === "Escape" && onDone()}
      />
      <div className="review-form-row">
        <select aria-label="Verdict" value={verdict} onChange={(e) => setVerdict(e.target.value as Verdict)}>
          <option value="comment">Comment</option>
          <option value="approve">Approve</option>
          <option value="request_changes">Request changes</option>
        </select>
        <span className="hint">
          {comments.length === 0
            ? "Comment on lines below to include them."
            : `Includes your ${comments.length} line comment${comments.length === 1 ? "" : "s"}.`}
        </span>
        <span className="spacer" />
        <button className="button small" onClick={onDone}>
          Cancel
        </button>
        <button className="button primary small" disabled={sending || empty} onClick={submit}>
          {sending ? "Posting…" : "Post review to GitHub"}
        </button>
      </div>
    </div>
  );
}

function CommentDraft(props: { onSave: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState("");
  const save = () => text.trim() && props.onSave(text.trim());
  return (
    <div className="comment draft">
      <textarea
        autoFocus
        rows={2}
        value={text}
        placeholder="Leave a comment…"
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) save();
          if (e.key === "Escape") props.onCancel();
        }}
      />
      <div className="comment-actions">
        <button className="button small" onClick={props.onCancel}>
          Cancel
        </button>
        <button className="button primary small" disabled={!text.trim()} onClick={save}>
          Add comment
        </button>
      </div>
    </div>
  );
}
