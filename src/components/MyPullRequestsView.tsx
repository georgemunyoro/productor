import { useEffect, useState } from "react";
import { api } from "../api";
import { useStore } from "../store";
import type { MyPrAction, MyPullRequest, RelatedChat } from "../types";
import { InboxTabs } from "./InboxTabs";
import { SidebarToggle } from "./SidebarToggle";

function ago(iso: string): string {
  const minutes = Math.max(0, Math.round((Date.now() - Date.parse(iso)) / 60_000));
  if (Number.isNaN(minutes)) return "";
  if (minutes < 60) return `updated ${minutes}m ago`;
  if (minutes < 60 * 24) return `updated ${Math.round(minutes / 60)}h ago`;
  return `updated ${Math.round(minutes / (60 * 24))}d ago`;
}

type Filter = "all" | "work" | "ready" | "waiting";

/** Something the author has to do before it can merge. */
const needsWork = (pr: MyPullRequest) =>
  pr.state.ci === "failing" || pr.state.conflicting || pr.state.changesRequestedBy.length > 0 || pr.state.unresolvedThreads > 0;
const ready = (pr: MyPullRequest) => pr.state.ready;
const waiting = (pr: MyPullRequest) => !pr.draft && !needsWork(pr) && !ready(pr);

const FILTERS: Record<Filter, { label: string; matches: (pr: MyPullRequest) => boolean }> = {
  all: { label: "All", matches: () => true },
  work: { label: "Needs work", matches: needsWork },
  ready: { label: "Ready to merge", matches: ready },
  waiting: { label: "Waiting on review", matches: waiting },
};

/** Needs work first, then ready to merge, then the rest. */
const rank = (pr: MyPullRequest) => (needsWork(pr) ? 0 : ready(pr) ? 1 : pr.draft ? 3 : 2);

/** What the list looked like last time, shown while it is checked again. */
let lastSeen: MyPullRequest[] | null = null;

/**
 * The user's own open pull requests: where each stands, the chats that
 * worked on it, and buttons that put the chat best placed to deal with it
 * to work.
 */
export function MyPullRequestsView() {
  const [mine, setMine] = useState<MyPullRequest[] | null>(lastSeen);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<Filter>(() => {
    try {
      return (localStorage.getItem("mine.filter") as Filter) || "all";
    } catch {
      return "all";
    }
  });

  const load = () => {
    setError(null);
    setLoading(true);
    api.myPullRequests().then(
      (found) => {
        lastSeen = found;
        setMine(found);
        setLoading(false);
      },
      (e) => {
        setError(String(e));
        setLoading(false);
      },
    );
  };
  useEffect(load, []);

  const pick = (next: Filter) => {
    setFilter(next);
    try {
      localStorage.setItem("mine.filter", next);
    } catch {
      // Remembering the filter is a convenience only.
    }
  };

  const shown = (mine ?? []).filter(FILTERS[filter].matches).sort((a, b) => rank(a) - rank(b));
  const count = (f: Filter) => (mine ?? []).filter(FILTERS[f].matches).length;

  return (
    <div className="chat">
      <header className="chat-header" data-tauri-drag-region>
        <SidebarToggle whenSidebar="hidden" />
        <InboxTabs />
        <span className="chat-branch">
          {mine ? `${count("work")} need work, ${count("ready")} ready to merge` : ""}
        </span>
        <button className="button small header-action" disabled={loading} onClick={load}>
          {loading ? "Checking…" : "Check now"}
        </button>
      </header>
      {error && <div className="banner">Could not list your pull requests: {error}</div>}
      {mine && mine.length > 0 && (
        <div className="filters">
          {(Object.keys(FILTERS) as Filter[]).map((f) => (
            <button
              key={f}
              className={"button small" + (filter === f ? " primary" : "")}
              aria-pressed={filter === f}
              onClick={() => pick(f)}
            >
              {FILTERS[f].label} {count(f)}
            </button>
          ))}
        </div>
      )}
      <div className="transcript">
        <div className="transcript-inner">
          {mine === null && loading && <p className="transcript-empty">Checking GitHub…</p>}
          {mine?.length === 0 && !error && <p className="transcript-empty">You have no open pull requests.</p>}
          {mine && mine.length > 0 && shown.length === 0 && (
            <p className="transcript-empty">None of your pull requests are in this state.</p>
          )}
          <ul className="member-list">
            {shown.map((pr) => (
              <PullRequestRow key={`${pr.repo}#${pr.number}`} pr={pr} />
            ))}
          </ul>
        </div>
      </div>
    </div>
  );
}

function StateChips({ pr }: { pr: MyPullRequest }) {
  const s = pr.state;
  const chips: { label: string; tone: string; title?: string }[] = [];
  if (pr.draft) chips.push({ label: "Draft", tone: "muted" });
  if (s.ready) chips.push({ label: "Ready to merge", tone: "running" });
  if (s.changesRequestedBy.length) chips.push({ label: `Changes requested by ${s.changesRequestedBy.join(", ")}`, tone: "danger" });
  if (s.approvedBy.length) chips.push({ label: `Approved by ${s.approvedBy.join(", ")}`, tone: "running" });
  if (s.ci === "failing") chips.push({ label: "CI failing", tone: "danger" });
  if (s.ci === "pending") chips.push({ label: "CI running", tone: "waiting" });
  if (s.ci === "passing" && !s.ready) chips.push({ label: "CI passing", tone: "running" });
  if (s.conflicting) chips.push({ label: "Conflicts", tone: "danger" });
  if (s.unresolvedThreads) {
    chips.push({ label: `${s.unresolvedThreads} open thread${s.unresolvedThreads === 1 ? "" : "s"}`, tone: "waiting" });
  }
  if (s.waitingOn.length && !s.ready) {
    chips.push({ label: `Waiting on ${s.waitingOn.slice(0, 3).join(", ")}${s.waitingOn.length > 3 ? "…" : ""}`, tone: "muted", title: s.waitingOn.join(", ") });
  }
  return (
    <>
      {chips.map((chip) => (
        <span key={chip.label} className={`chip tone-${chip.tone}`} title={chip.title}>
          {chip.label}
        </span>
      ))}
    </>
  );
}

const chatLabel = (chat: RelatedChat) =>
  `${chat.title} · ${chat.workspaceName ?? "quick chat"} · ${chat.reason}${chat.onBranch ? " · on the branch" : ""}`;

function PullRequestRow({ pr }: { pr: MyPullRequest }) {
  const { selectChat, openPrWorkspace, reportError, refresh } = useStore.getState();
  const opening = useStore((s) => s.openingPr);
  const statuses = useStore((s) => s.statuses);
  const [chatId, setChatId] = useState(pr.related[0]?.chatId ?? "");
  const [asking, setAsking] = useState(false);
  const [question, setQuestion] = useState("");
  const [sent, setSent] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const chat = pr.related.find((c) => c.chatId === chatId) ?? pr.related[0];
  const busy = chat ? (statuses[chat.chatId] ?? "idle") !== "idle" : false;
  const key = `${pr.repo}#${pr.number}`;

  const send = async (action: MyPrAction, label: string, text?: string) => {
    if (!chat) return;
    setSending(true);
    try {
      await api.myPrAction(chat.chatId, pr.repo, pr.number, action, text);
      setSent(`${label} sent to “${chat.title}”`);
      setAsking(false);
      setQuestion("");
      void refresh();
    } catch (e) {
      reportError(e);
    } finally {
      setSending(false);
    }
  };

  const s = pr.state;
  const actions: { action: MyPrAction; label: string; when: boolean }[] = [
    { action: "address_comments", label: "Address comments", when: s.unresolvedThreads > 0 || s.changesRequestedBy.length > 0 },
    { action: "fix_ci", label: "Fix CI", when: s.ci === "failing" },
    { action: "resolve_conflicts", label: "Resolve conflicts", when: s.conflicting },
  ];
  const cannot = !chat?.canAct
    ? "This chat is not in a workspace, so it cannot change code. Pick a workspace chat."
    : busy
      ? "This chat's agent is busy. Try again when it has finished."
      : undefined;

  return (
    <li className="inbox-item">
      <div className="inbox-main">
        <span className="inbox-top">
          <span className="inbox-title">{pr.title}</span>
        </span>
        <span className="inbox-meta">
          <span>
            {pr.repo} #{pr.number} · <code>{pr.branch}</code> · {ago(pr.updatedAt)}
          </span>
          <StateChips pr={pr} />
        </span>

        {pr.related.length > 0 ? (
          <span className="pr-chats">
            <label className="pr-chat-pick">
              <span>Chat</span>
              <select value={chat?.chatId} onChange={(e) => setChatId(e.target.value)} aria-label="Chat to use">
                {pr.related.map((c) => (
                  <option key={c.chatId} value={c.chatId}>
                    {chatLabel(c)}
                  </option>
                ))}
              </select>
            </label>
            {pr.related.length > 1 && (
              <span className="hint">
                {pr.related.length} chats worked on this; the one with the most context is picked.
              </span>
            )}
          </span>
        ) : (
          <span className="inbox-reason">No chat has worked on this pull request yet.</span>
        )}

        <span className="inbox-actions">
          {chat ? (
            <button className="button small primary" onClick={() => selectChat(chat.chatId)}>
              Open chat
            </button>
          ) : (
            <button
              className="button small primary"
              disabled={opening !== null}
              title="Check this pull request's branch out in a new workspace"
              onClick={() => openPrWorkspace(pr.repo, pr.number)}
            >
              {opening === key ? "Opening…" : "Open as workspace"}
            </button>
          )}
          {chat &&
            actions
              .filter((a) => a.when)
              .map((a) => (
                <button
                  key={a.action}
                  className="button small"
                  disabled={sending || Boolean(cannot)}
                  title={cannot ?? `Ask “${chat.title}” to ${a.label.toLowerCase()}`}
                  onClick={() => send(a.action, a.label)}
                >
                  {a.label}
                </button>
              ))}
          {chat && (
            <button className="button small" disabled={busy} onClick={() => setAsking(!asking)}>
              Ask…
            </button>
          )}
          <button className="button small" onClick={() => api.openUrl(pr.url).catch(reportError)}>
            Open on GitHub
          </button>
        </span>
        {asking && chat && (
          <form
            className="pr-ask"
            onSubmit={(e) => {
              e.preventDefault();
              if (question.trim()) void send("ask", "Message", question);
            }}
          >
            <input
              autoFocus
              placeholder={`Tell “${chat.title}” what to do about this PR…`}
              value={question}
              onChange={(e) => setQuestion(e.target.value)}
              onKeyDown={(e) => e.key === "Escape" && setAsking(false)}
            />
            <button className="button small primary" disabled={sending || !question.trim()}>
              Send
            </button>
          </form>
        )}
        {sent && chat && (
          <span className="inbox-reason">
            {sent}.{" "}
            <button className="link-button" onClick={() => selectChat(chat.chatId)}>
              Open it
            </button>
          </span>
        )}
      </div>
    </li>
  );
}
