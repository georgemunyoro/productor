export interface Repo {
  id: string;
  name: string;
  path: string;
  runScript: string | null;
  /** Command run in each new workspace, e.g. to install dependencies. */
  setupScript: string | null;
}

/** A pull request that a review chat or review workspace is about. */
export interface LinkedPr {
  /** `owner/name`. */
  repo: string;
  number: number;
}

export interface Workspace {
  id: string;
  repoId: string;
  name: string;
  branch: string;
  path: string;
  createdAt: number;
  archived: boolean;
  groupId: string | null;
  /** The agent looks after this workspace's pull request without being asked. */
  autoPr: boolean;
  /** Pushes to the workspace's own branch go ahead without asking. */
  autoPush: boolean;
  /** Set when the workspace exists to review someone else's pull request. */
  linkedPr: LinkedPr | null;
}

export interface Group {
  id: string;
  name: string;
}

export type AgentKind = "claude" | "codex" | "antigravity";

export const AGENT_NAMES: Record<AgentKind, string> = { claude: "Claude", codex: "Codex", antigravity: "Antigravity" };

export interface Chat {
  id: string;
  agent: AgentKind;
  /** Null for a quick chat, which belongs to a repository instead. */
  workspaceId: string | null;
  repoId: string | null;
  cwd: string | null;
  title: string | null;
  sessionId: string | null;
  createdAt: number;
  turns: number;
  /** Only set on quick chats; a workspace's chats follow its group. */
  groupId: string | null;
  /** The agent plans and waits for approval before changing anything. */
  plan: boolean;
  /** The pull request this chat is reviewing, if it is a review. */
  linkedPr: LinkedPr | null;
  /** Model name as the agent's CLI knows it; null means the agent's own default. */
  model: string | null;
  /** Whether fast mode is asked for; null means the agent's own default. */
  fast: boolean | null;
  /** Set on a chat started from an inbox item; such chats are reached through the inbox. */
  inboxId: string | null;
  /** Still named after the first line of its first message; a better name is on its way. */
  autoTitle?: boolean;
  /** Set aside as done: listed apart, and brought back by a new message. */
  finished?: boolean;
  /** When a message was last sent or answered. */
  lastActive?: number;
}

export type ChatStatus = "idle" | "running" | "awaiting_permission";

/**
 * A transcript event: a line of Claude Code's stream-json output, a Codex event
 * translated into that shape, or one of our own `productor_*` events.
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type AgentEvent = { type: string } & Record<string, any>;

/** Work an agent left running while it waits: a subagent or a shell command. */
export interface BackgroundTask {
  id: string;
  /** "local_agent", "local_bash" and so on. */
  kind: string;
  description: string;
  /** What it is doing now, when the agent has said. */
  progress: string | null;
  startedAt: number;
}

export interface PermissionRequest {
  requestId: string;
  toolName: string;
  input: Record<string, unknown>;
}

/** A pull request on GitHub that is waiting for the user's review. */
/** The item's chat has written a brief and not been asked to review yet. */
export const briefOnly = (item: InboxItem) => Boolean(item.chatId && item.brief && item.status === "new");

export interface InboxItem {
  id: string;
  kind: "review_request";
  /** `owner/name`. */
  repo: string;
  number: number;
  title: string;
  author: string;
  url: string;
  /** The agent's review chat, once one has been started. */
  chatId: string | null;
  status: "new" | "running" | "needs_approval" | "done" | "failed";
  /** The agent's findings, once it has finished. */
  summary: string;
  /** When Productor first saw the request. */
  createdAt: number;
  /** When the pull request last changed on GitHub (ISO timestamp). */
  updatedAt: string;
  read: boolean;
  /** Asked of you by name, rather than of a team you are on. */
  direct: boolean;
  /** The user's teams it was asked of, by name. */
  teams: string[];
  /** "link" when the user started it from a link; then `number` is 0 until the agent finds the pull requests. */
  source?: string;
  /** Removed by the user; kept only so it does not reappear. */
  dismissed: boolean;
  /** A quick read of the pull request: what it does and how soon to review it. */
  triage?: Triage | null;
  /** The agent's brief, written in `chatId` before any review: "" (none), running, ready or failed. */
  brief?: "" | "running" | "ready" | "failed";
  /** Where people asked for it in watched Slack channels, newest first. */
  slack?: SlackAsk[];
}

/** A message in a watched Slack channel that links a pull request. */
export interface SlackAsk {
  repo: string;
  number: number;
  /** The channel's name, without the #. */
  channel: string;
  channelId: string;
  author: string;
  text: string;
  /** Slack's timestamp for the message: seconds since 1970, with a fraction. */
  ts: string;
  /** Opens the message in Slack. */
  link: string;
  mentionsMe: boolean;
}

export type TriagePriority = "now" | "today" | "later" | "skip";

export interface Triage {
  status: "running" | "done" | "failed";
  /** Empty until a first triage has finished. */
  priority: TriagePriority | "";
  effort: "quick" | "moderate" | "deep" | "";
  /** What the pull request does. */
  summary: string;
  /** Why it got its priority. */
  reason: string;
  error: string;
  /** The pull request's `updatedAt` when it was read; anything else means it changed since. */
  seenUpdate: string;
  at: number;
}

/** The state on GitHub of a workspace's pull request. */
export interface PrStatus {
  number: number;
  title: string;
  url: string;
  state: "OPEN" | "MERGED" | "CLOSED";
  draft: boolean;
  ci: "passing" | "failing" | "pending" | "none";
  failingChecks: string[];
  review: "approved" | "changes_requested" | "review_required" | "none";
  /** Ids of review threads nobody has resolved. */
  unresolvedThreads: string[];
  mergeable: "mergeable" | "conflicting" | "unknown";
  headSha: string;
}

export type PrAction = "create_pr" | "fix_ci" | "address_comments" | "resolve_conflicts";

/** What each agent uses when a chat does not choose, from the agents' own config. */
export interface AgentDefaults {
  claudeModel: string | null;
  codexModel: string | null;
  codexFast: boolean;
}

/** Who Claude agents run as, from `claude auth status`. */
export interface ClaudeAccount {
  /** Productor's own account rather than the terminal's. */
  separate: boolean;
  /** Claude Code's configuration folder for that account. */
  folder: string;
  status: {
    loggedIn: boolean;
    /** claude.ai, api_key, none… */
    method: string | null;
    email: string | null;
    org: string | null;
    plan: string | null;
    apiKeySource: string | null;
  };
}

export interface Settings {
  /** Bill an API key from the environment instead of the subscription login. */
  useApiKey: boolean;
  /** Claude runs on an account of Productor's own, not the terminal's. */
  separateClaudeAccount: boolean;
  /** Command that opens a folder in the user's editor. */
  editor: string;
  /** Start new workspaces as copy-on-write clones of an existing checkout. */
  shareCheckouts: boolean;
  /** Agents use every tool without asking; questions and plans still come to the user. */
  fullAuto: boolean;
  /** How the user wants pull requests reviewed, in their words. */
  reviewRules: string;
  /** Agents post their reviews themselves instead of leaving it to a click. */
  reviewAutoPost: boolean;
  /** The macOS voice that narrates agents' videos; empty picks the best installed. */
  voice: string;
  /** How the user wants review requests prioritised; empty means the default. */
  triageRules: string;
  /** The agent reviews run on; empty means Claude. */
  reviewAgent: "" | AgentKind;
  /** The model reviews use; empty leaves it to the agent. */
  reviewModel: string;
  /** Slack channels, by name, whose messages linking pull requests count as review requests. */
  slackChannels: string[];
}

export interface ThreadComment {
  author: string;
  body: string;
  createdAt: string;
  url: string;
}

/** A review conversation on GitHub, attached to a line of the diff. */
export interface Thread {
  id: string;
  path: string;
  line: number | null;
  /** RIGHT is the new version of the file, LEFT the old. */
  side: "LEFT" | "RIGHT";
  resolved: boolean;
  /** The code under it has changed since it was written. */
  outdated: boolean;
  comments: ThreadComment[];
  /** The reply the workspace's agent has proposed. */
  draft: string | null;
}

/** "pending" is a draft review, left for the user to submit on GitHub. */
export type Verdict = "comment" | "approve" | "request_changes" | "pending";

/** A slash command the agent accepts. */
export interface SlashCommand {
  name: string;
  description: string;
}

/** A file attached to a message that has not been sent yet. */
export interface Attachment {
  path: string;
  name: string;
  /** Data URL for showing an image before it is sent. */
  preview?: string;
}

export interface SearchHit {
  chatId: string;
  who: "you" | "agent";
  snippet: string;
}

/** One of the user's own open pull requests. */
export interface MyPullRequest {
  repo: string;
  number: number;
  title: string;
  url: string;
  draft: boolean;
  updatedAt: string;
  branch: string;
  state: {
    ci: "passing" | "failing" | "pending" | "none";
    approvedBy: string[];
    changesRequestedBy: string[];
    /** People and teams asked to review who have not yet. */
    waitingOn: string[];
    unresolvedThreads: number;
    conflicting: boolean;
    ready: boolean;
  };
  /** Chats that worked on it, the best placed to pick it up first. */
  related: RelatedChat[];
}

export interface RelatedChat {
  chatId: string;
  workspaceId: string | null;
  workspaceName: string | null;
  title: string;
  /** Why it is listed, e.g. "Opened this PR". */
  reason: string;
  /** Its worktree has the pull request's branch checked out now. */
  onBranch: boolean;
  /** A workspace chat, so it can change and push code. */
  canAct: boolean;
  lastActive: number;
}

export type MyPrAction = "fix_ci" | "address_comments" | "resolve_conflicts" | "ask";

export interface HealthCheck {
  name: string;
  ok: boolean;
  detail: string;
  /** What to do about it, when it is not ok. */
  fix: string;
}

/** A git worktree an agent made for itself, inside or beside a workspace. */
export interface AgentWorktree {
  path: string;
  repo: string;
  /** The workspace it came from, when that can be told. */
  workspaceId: string | null;
  /** The branch checked out, or the commit. */
  branch: string;
  kb: number;
  changed: number;
  untracked: number;
  /** Commits on no remote branch; null when that couldn't be told. */
  unpushed: number | null;
  /** One of its workspace's agents is at work. */
  inUse: boolean;
  /** Removing it loses nothing and disturbs no one. */
  safe: boolean;
  touched: number;
}

export interface StorageEntry {
  /** Null for a shared checkout that belongs to no workspace. */
  workspaceId: string | null;
  name: string;
  path: string;
  kb: number;
}

/** An MCP server in Claude Code's own configuration, with its settings as Claude Code keeps them. */
export interface McpServer {
  name: string;
  config: Record<string, unknown>;
}

/** How an MCP server was doing when last connected to. */
export interface McpStatus {
  name: string;
  /** The command or address it is reached by. */
  target: string;
  /** "off" covers servers that are not set up or not yet approved. */
  state: "connected" | "needs_auth" | "failed" | "off";
  /** Why it failed or is off, when Claude Code says. */
  detail: string;
}
