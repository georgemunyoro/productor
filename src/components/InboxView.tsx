import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api";
import { useStore } from "../store";
import { useUi } from "../ui";
import { AGENT_NAMES, briefOnly, type InboxItem, type PrStatus, type SlackAsk, type TriagePriority } from "../types";
import { InboxTabs } from "./InboxTabs";
import { prChips } from "./PrStatusMarks";
import { SidebarToggle } from "./SidebarToggle";

const STATUS: Record<InboxItem["status"], { label: string; dot: string }> = {
  new: { label: "Not reviewed", dot: "idle" },
  running: { label: "Agent is reviewing", dot: "running" },
  needs_approval: { label: "Agent needs approval", dot: "awaiting_permission" },
  done: { label: "Agent review ready", dot: "done" },
  failed: { label: "Agent review failed", dot: "failed" },
};

const BRIEF: Record<NonNullable<InboxItem["brief"]> & string, { label: string; tone: string }> = {
  "": { label: "", tone: "muted" },
  running: { label: "Writing brief…", tone: "running" },
  ready: { label: "Brief ready", tone: "accent" },
  failed: { label: "Brief failed", tone: "danger" },
};

const PRIORITIES: { key: TriagePriority; label: string; tone: string }[] = [
  { key: "now", label: "Review now", tone: "danger" },
  { key: "today", label: "Review today", tone: "accent" },
  { key: "later", label: "Can wait", tone: "waiting" },
  { key: "skip", label: "Probably skip", tone: "muted" },
];
const PRIORITY = Object.fromEntries(PRIORITIES.map((p) => [p.key, p])) as Record<TriagePriority, (typeof PRIORITIES)[number]>;
const EFFORT: Record<string, string> = { quick: "Quick read", moderate: "A focused sitting", deep: "Deep review" };

/** Whether the next Triage run would read this item: never triaged, failed, or changed since. */
const wantsTriage = (item: InboxItem) => {
  if (item.number <= 0 || !item.repo) return false;
  const t = item.triage;
  return !t || t.status === "failed" || (t.status === "done" && t.seenUpdate !== item.updatedAt);
};
const triaging = (item: InboxItem) => item.triage?.status === "running";
/** Triaged at some point, even if the pull request has changed since. */
const priorityOf = (item: InboxItem): TriagePriority | null => item.triage?.priority || null;

type Sort = "updated" | "oldest" | "requested" | "repo" | "author";

interface Filters {
  text: string;
  /** Who the review was asked of: "all", "me", "team", "slack", or "team:<name>" for one team. */
  asked: string;
  repo: string;
  review: "all" | "none" | "started" | "unread";
  hideBots: boolean;
  sort: Sort;
  /** Lay the list out in sections by triage priority. */
  byPriority: boolean;
}

const DEFAULTS: Filters = {
  text: "",
  asked: "all",
  repo: "all",
  review: "all",
  hideBots: false,
  sort: "updated",
  byPriority: true,
};

const STORAGE_KEY = "inbox.filters";

function loadFilters(): Filters {
  try {
    // The search text is not worth carrying over between sessions.
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}"), text: "" };
  } catch {
    return DEFAULTS;
  }
}

const isBot = (item: InboxItem) => item.author.endsWith("[bot]");

const inSlack = (item: InboxItem) => (item.slack?.length ?? 0) > 0;

function matches(item: InboxItem, f: Filters): boolean {
  if (f.asked === "slack" && !inSlack(item)) return false;
  if (f.asked === "me" && !item.direct) return false;
  if (f.asked === "team" && item.direct) return false;
  if (f.asked.startsWith("team:") && !(item.teams ?? []).includes(f.asked.slice("team:".length))) return false;
  if (f.repo !== "all" && item.repo !== f.repo) return false;
  if (f.review === "none" && item.chatId) return false;
  if (f.review === "started" && !item.chatId) return false;
  if (f.review === "unread" && item.read) return false;
  if (f.hideBots && isBot(item)) return false;
  const needle = f.text.trim().toLowerCase();
  if (!needle) return true;
  const asks = (item.slack ?? []).map((a) => `#${a.channel} ${a.author} ${a.text}`).join(" ");
  return `${item.title} ${item.repo} #${item.number} ${item.author} ${item.triage?.summary ?? ""} ${asks}`.toLowerCase().includes(needle);
}

const COMPARE: Record<Sort, (a: InboxItem, b: InboxItem) => number> = {
  updated: (a, b) => b.updatedAt.localeCompare(a.updatedAt),
  oldest: (a, b) => a.updatedAt.localeCompare(b.updatedAt),
  requested: (a, b) => b.createdAt - a.createdAt || b.updatedAt.localeCompare(a.updatedAt),
  repo: (a, b) => a.repo.localeCompare(b.repo) || b.number - a.number,
  author: (a, b) => a.author.localeCompare(b.author, undefined, { sensitivity: "base" }) || b.number - a.number,
};

/** How long ago a Slack message was posted, from its timestamp. */
function slackAgo(ts: string): string {
  const minutes = Math.max(0, Math.round((Date.now() - Number.parseFloat(ts) * 1000) / 60_000));
  if (Number.isNaN(minutes)) return "";
  if (minutes < 60) return `${minutes}m ago`;
  if (minutes < 60 * 24) return `${Math.round(minutes / 60)}h ago`;
  return `${Math.round(minutes / (60 * 24))}d ago`;
}

function ago(iso: string): string {
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return "";
  const minutes = Math.max(0, Math.round((Date.now() - then) / 60_000));
  if (minutes < 60) return `updated ${minutes}m ago`;
  if (minutes < 60 * 24) return `updated ${Math.round(minutes / 60)}h ago`;
  return `updated ${Math.round(minutes / (60 * 24))}d ago`;
}

export function InboxView() {
  const inbox = useStore((s) => s.inbox);
  const reviewingItemId = useStore((s) => s.reviewingItemId);
  const problem = useStore((s) => s.problems.inbox);
  const slackProblem = useStore((s) => s.problems.slack);
  const prs = useStore((s) => s.prs);
  const chats = useStore((s) => s.chats);
  // Live state of the pull request, known once a review has been started.
  const prOf = (item: InboxItem) => {
    const chat = chats.find((c) => c.id === item.chatId);
    return chat ? prs[chat.workspaceId ?? chat.id] : undefined;
  };
  const { reviewInboxItem, briefInboxItem, reviewInboxItems, markInboxRead, deleteInboxItem, refreshInbox, triageInbox, reportError } =
    useStore.getState();
  const [refreshing, setRefreshing] = useState(false);
  const [filters, setFilters] = useState(loadFilters);

  const update = (patch: Partial<Filters>) => {
    const next = { ...filters, ...patch };
    setFilters(next);
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
    } catch {
      // Remembering the filters is a convenience only.
    }
  };

  const all = useMemo(() => inbox.filter((i) => !i.dismissed), [inbox]);
  const repos = useMemo(() => [...new Set(all.map((i) => i.repo))].sort(), [all]);
  // A remembered repository filter may name one with nothing waiting any more.
  const teams = useMemo(() => [...new Set(all.flatMap((i) => i.teams ?? []))].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" })), [all]);
  const active = {
    ...filters,
    repo: repos.includes(filters.repo) ? filters.repo : "all",
    // A team that no longer has anything waiting falls back to everything.
    asked: !filters.asked.startsWith("team:") || teams.includes(filters.asked.slice(5)) ? filters.asked : "all",
  };
  const items = useMemo(
    // Asks in Slack come first: people raise them there when they need them soon.
    () => all.filter((i) => matches(i, active)).sort((a, b) => Number(inSlack(b)) - Number(inSlack(a)) || COMPARE[active.sort](a, b)),
    [all, active],
  );
  const unread = all.filter((i) => !i.read).length;
  const filtered = items.length !== all.length;
  const running = all.filter(triaging).length;
  const untriaged = all.filter(wantsTriage).length;
  const triageable = all.filter((i) => i.number > 0 && i.repo).length;
  // Sections only once something has a priority to put it in.
  const grouped = active.byPriority && all.some(priorityOf);
  const sections = grouped
    ? [
        ...PRIORITIES.map((p) => ({ key: p.key, label: p.label, items: items.filter((i) => priorityOf(i) === p.key) })),
        { key: "none", label: "Not triaged yet", items: items.filter((i) => !priorityOf(i)) },
      ].filter((s) => s.items.length > 0)
    : [{ key: "all", label: "", items }];

  // Keyboard triage: one item is current, and single keys act on it.
  const ordered = sections.flatMap((s) => s.items);
  const [currentId, setCurrentId] = useState<string | null>(null);
  const current = ordered.find((i) => i.id === currentId) ?? null;
  const keys = useRef({ ordered, current, untriaged, running });
  keys.current = { ordered, current, untriaged, running };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.defaultPrevented) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable=true]")) return;
      const ui = useUi.getState();
      if (ui.paletteOpen || ui.reviewOpen) return;
      const { ordered, current, untriaged, running } = keys.current;
      const at = current ? ordered.indexOf(current) : -1;
      const move = (step: number) => {
        const next = ordered[Math.min(ordered.length - 1, Math.max(0, at < 0 ? 0 : at + step))];
        if (next) setCurrentId(next.id);
      };
      const store = useStore.getState();
      switch (e.key) {
        case "j":
        case "ArrowDown":
          move(1);
          break;
        case "k":
        case "ArrowUp":
          move(-1);
          break;
        case "r":
          if (!current || store.reviewingItemId) return;
          // Starts the review and stays here, for going down the list.
          void store.reviewInboxItems([current]);
          move(1);
          break;
        case "b":
          if (!current || store.reviewingItemId) return;
          void store.briefInboxItem(current);
          break;
        case "Enter":
          if (!current || store.reviewingItemId) return;
          // Opens whatever chat it has, brief or review; otherwise reviews.
          if (current.chatId) void store.briefInboxItem(current);
          else void store.reviewInboxItem(current);
          break;
        case "o":
          if (!current) return;
          if (!current.read) void store.markInboxRead(current.id);
          api.openUrl(current.url).catch(store.reportError);
          break;
        case "x": {
          if (!current) return;
          // The next one along becomes current, or the one before at the end.
          const after = ordered[at + 1] ?? ordered[at - 1];
          setCurrentId(after?.id ?? null);
          void store.deleteInboxItem(current.id);
          break;
        }
        case "t":
          if (running > 0) return;
          void store.triageInbox(untriaged === 0);
          break;
        case "Escape":
          if (!current) return;
          setCurrentId(null);
          break;
        default:
          return;
      }
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  useEffect(() => {
    if (currentId) document.querySelector(`[data-inbox-id="${currentId}"]`)?.scrollIntoView({ block: "nearest" });
  }, [currentId]);

  const refresh = async () => {
    setRefreshing(true);
    await refreshInbox();
    setRefreshing(false);
  };

  return (
    <div className="chat">
      <header className="chat-header" data-tauri-drag-region>
        <SidebarToggle whenSidebar="hidden" />
        <InboxTabs />
        <span className="chat-branch">
          {all.length === 0
            ? "nothing waiting"
            : `${filtered ? `${items.length} of ` : ""}${all.length} waiting, ${unread} unread`}
        </span>
        <button className="button small header-action" disabled={refreshing} onClick={refresh}>
          {refreshing ? "Checking…" : "Check now"}
        </button>
        <button
          className={"button small" + (untriaged > 0 && running === 0 ? " primary" : "")}
          disabled={running > 0 || triageable === 0}
          title={
            untriaged > 0
              ? "Have Claude read each pull request not triaged since it last changed: what it does, and how soon it deserves your review"
              : "Read every pull request again"
          }
          onClick={() => void triageInbox(untriaged === 0)}
        >
          {running > 0 ? `Triaging ${running}…` : untriaged > 0 ? `Triage ${untriaged}` : "Triage again"}
        </button>
        <button className="button small" disabled={unread === 0} onClick={() => markInboxRead(null)}>
          Mark all read
        </button>
      </header>

      {problem && (
        <div className="banner">
          Could not check GitHub for review requests, so this list may be out of date: {problem}
        </div>
      )}
      {slackProblem && (
        <div className="banner">Could not check Slack for review requests: {slackProblem}</div>
      )}
      {all.length > 0 && (
        <div className="filters">
          <span className="inbox-keys" title="Keyboard triage">
            <kbd>j</kbd>/<kbd>k</kbd> move · <kbd>r</kbd> review · <kbd>b</kbd> brief · <kbd>↵</kbd> open · <kbd>o</kbd> GitHub ·{" "}
            <kbd>x</kbd> remove · <kbd>t</kbd> triage
          </span>
          <input
            type="search"
            aria-label="Search the inbox"
            placeholder="Search title, repository, number or author…"
            value={filters.text}
            onChange={(e) => update({ text: e.target.value })}
          />
          <select
            aria-label="Who the review was asked of"
            value={active.asked}
            onChange={(e) => update({ asked: e.target.value })}
          >
            <option value="all">Asked of anyone</option>
            <option value="me">Asked of me</option>
            <option value="team">Asked of my teams</option>
            {all.some(inSlack) && <option value="slack">Asked in Slack</option>}
            {teams.length > 0 && (
              <optgroup label="Asked of one team">
                {teams.map((team) => (
                  <option key={team} value={`team:${team}`}>
                    {team}
                  </option>
                ))}
              </optgroup>
            )}
          </select>
          {repos.length > 1 && (
            <select
              aria-label="Repository"
              value={active.repo}
              onChange={(e) => update({ repo: e.target.value })}
            >
              <option value="all">All repositories</option>
              {repos.map((repo) => (
                <option key={repo} value={repo}>
                  {repo}
                </option>
              ))}
            </select>
          )}
          <select
            aria-label="Agent review"
            value={active.review}
            onChange={(e) => update({ review: e.target.value as Filters["review"] })}
          >
            <option value="all">Any state</option>
            <option value="unread">Unread</option>
            <option value="none">No agent review yet</option>
            <option value="started">Has an agent review</option>
          </select>
          <label>
            <input
              type="checkbox"
              checked={active.hideBots}
              onChange={(e) => update({ hideBots: e.target.checked })}
            />
            Hide bots
          </label>
          <label>
            <input
              type="checkbox"
              checked={active.byPriority}
              onChange={(e) => update({ byPriority: e.target.checked })}
            />
            Group by priority
          </label>
          <label>
            Sort
            <select value={active.sort} onChange={(e) => update({ sort: e.target.value as Sort })}>
              <option value="updated">Recently updated</option>
              <option value="oldest">Least recently updated</option>
              <option value="requested">Newest in inbox</option>
              <option value="repo">Repository</option>
              <option value="author">Author</option>
            </select>
          </label>
        </div>
      )}

      <div className="transcript">
        <div className="transcript-inner">
          {all.length === 0 && (
            <p className="transcript-empty">
              Pull requests waiting for your review appear here. Productor checks GitHub every
              couple of minutes while it is open, and the Slack channels you name in Settings.
            </p>
          )}
          {all.length > 0 && items.length === 0 && (
            <p className="transcript-empty">
              Nothing matches these filters.{" "}
              <button className="button small" onClick={() => update({ ...DEFAULTS, sort: filters.sort })}>
                Clear filters
              </button>
            </p>
          )}
          {sections.map((section) => {
            const unreviewed = section.items.filter((i) => (!i.chatId || briefOnly(i)) && i.brief !== "running");
            return (
              <section key={section.key} className="inbox-section">
                {grouped && (
                  <h3 className="inbox-section-head">
                    <span>{section.label}</span>
                    <span className="inbox-section-count">{section.items.length}</span>
                    {section.key !== "skip" && unreviewed.length > 0 && (
                      <button
                        className="button small"
                        disabled={reviewingItemId !== null}
                        title="Start an agent review of each one here that has none yet, and stay in the inbox"
                        onClick={() => void reviewInboxItems(unreviewed)}
                      >
                        {unreviewed.length === 1 ? "Review it" : `Review all ${unreviewed.length}`}
                      </button>
                    )}
                  </h3>
                )}
                <ul className="member-list">
                  {section.items.map((item) => (
                    <InboxRow
                      key={item.id}
                      item={item}
                      current={item.id === currentId}
                      onSelect={() => setCurrentId(item.id)}
                      pr={prOf(item)}
                      busy={reviewingItemId !== null}
                      starting={reviewingItemId === item.id}
                      onReview={() => reviewInboxItem(item)}
                      onBrief={() => briefInboxItem(item)}
                      onOpen={() => {
                        if (!item.read) void markInboxRead(item.id);
                        api.openUrl(item.url).catch(reportError);
                      }}
                      onRemove={() => deleteInboxItem(item.id)}
                    />
                  ))}
                </ul>
              </section>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function InboxRow(props: {
  item: InboxItem;
  current: boolean;
  onSelect: () => void;
  pr: PrStatus | undefined;
  busy: boolean;
  starting: boolean;
  onReview: () => void;
  onBrief: () => void;
  onOpen: () => void;
  onRemove: () => void;
}) {
  const { item, pr, busy, starting } = props;
  // New reviews run on the agent and model chosen in Settings.
  const reviewAgent = useStore((s) => s.settings.reviewAgent) || "claude";
  const reviewModel = useStore((s) => s.settings.reviewModel);
  const triage = item.triage;
  const priority = priorityOf(item);
  const stale = triage?.status === "done" && triage.seenUpdate !== item.updatedAt;
  const briefed = briefOnly(item);
  return (
    <li
      className={"inbox-item" + (item.read ? "" : " unread") + (props.current ? " current" : "")}
      data-inbox-id={item.id}
      aria-current={props.current || undefined}
      onClick={props.onSelect}
    >
      <div className="inbox-main">
        <span className="inbox-top">
          <span className={`dot ${briefed && item.brief === "running" ? "running" : STATUS[item.status].dot}`} aria-hidden />
          <span className="inbox-title">{item.title}</span>
        </span>
        <span className="inbox-meta">
          <span>
            {item.number > 0 ? `${item.repo} #${item.number}` : item.url}
            {item.author && ` · by ${item.author}`}
            {item.updatedAt && ` · ${ago(item.updatedAt)}`}
          </span>
          {priority && <span className={`chip tone-${PRIORITY[priority].tone}`}>{PRIORITY[priority].label}</span>}
          {triage?.effort && <span className="chip">{EFFORT[triage.effort]}</span>}
          {triaging(item) && <span className="chip tone-running">Triaging…</span>}
          {stale && (
            <span className="chip" title="The pull request has changed since it was triaged; Triage reads it again">
              Changed since triage
            </span>
          )}
          {inSlack(item) && (
            <span className="chip tone-accent" title="Someone asked for this review in a Slack channel you watch">
              Asked in {[...new Set(item.slack!.map((a) => `#${a.channel}`))].join(", ")}
            </span>
          )}
          {item.source !== "slack" && (
          <span className={"chip" + (item.direct ? " direct" : "")}>
            {item.source === "link"
              ? "You asked for this"
              : item.direct
                ? "Asked of you"
                : item.teams?.length
                  ? `Asked of ${item.teams.join(", ")}`
                  : "Asked of your team"}
          </span>
          )}
          {item.brief ? (
            briefOnly(item) && <span className={`chip tone-${BRIEF[item.brief].tone}`}>{BRIEF[item.brief].label}</span>
          ) : null}
          {!briefOnly(item) && <span className={`chip ${item.status}`}>{STATUS[item.status].label}</span>}
          {pr &&
            prChips(pr).map((chip) => (
              <span key={chip.label} className={`chip tone-${chip.tone}`} title={chip.title}>
                {chip.label}
              </span>
            ))}
        </span>
        {inSlack(item) && <SlackQuote ask={item.slack![0]} more={item.slack!.length - 1} />}
        {triage?.summary && <span className="inbox-triage">{triage.summary}</span>}
        {triage?.reason && (
          <span className="inbox-reason">
            <strong>Why {priority ? PRIORITY[priority].label.toLowerCase() : "this priority"}:</strong> {triage.reason}
          </span>
        )}
        {triage?.status === "failed" && (
          <span className="inbox-reason failed">Could not triage this one: {triage.error}</span>
        )}
        {item.summary && (
          <span className="inbox-summary">
            {briefOnly(item) ? <strong>Brief: </strong> : triage?.summary && <strong>Agent review: </strong>}
            {item.summary}
          </span>
        )}
        <span className="inbox-actions">
          {briefed && (
            <button className="button small primary" disabled={busy} onClick={props.onBrief}>
              {item.brief === "running" ? "Open brief" : "Read brief"}
            </button>
          )}
          <button
            className={"button small" + (briefed ? "" : " primary")}
            disabled={busy || item.brief === "running"}
            title={
              item.brief === "running"
                ? "Wait for the brief; the review then carries on in the same chat"
                : item.chatId && !briefed
                  ? undefined
                  : `Reviews with ${AGENT_NAMES[reviewAgent]}${reviewModel ? ` (${reviewModel})` : ""}; change it in Settings → Reviews`
            }
            onClick={props.onReview}
          >
            {starting && !briefed
              ? "Starting…"
              : item.chatId && !briefed
                ? "Open agent review"
                : `Have ${AGENT_NAMES[reviewAgent]} review it`}
          </button>
          {!item.chatId && item.number > 0 && (
            <button
              className="button small"
              disabled={busy}
              title="An agent reads the pull request and the code around it, and explains what it changes and where the risks are, so you can review without reading the diff"
              onClick={props.onBrief}
            >
              Brief me
            </button>
          )}
          <button className="button small" onClick={props.onOpen}>
            Open on GitHub
          </button>
        </span>
      </div>
      <button className="icon-button" title="Remove from inbox" onClick={props.onRemove}>
        ×
      </button>
    </li>
  );
}

/** The latest Slack message asking for this review, as the person wrote it. */
function SlackQuote({ ask, more }: { ask: SlackAsk; more: number }) {
  return (
    <span className="inbox-slack">
      <q>{ask.text}</q>
      <span className="inbox-slack-who">
        {ask.author} in #{ask.channel}, {slackAgo(ask.ts)}
        {more > 0 && ` · asked ${more} more time${more === 1 ? "" : "s"}`} ·{" "}
        <a
          href={ask.link}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            void api.openUrl(ask.link);
          }}
        >
          Open in Slack
        </a>
      </span>
    </span>
  );
}
