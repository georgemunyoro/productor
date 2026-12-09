/**
 * A stand-in for the Tauri backend, for running the interface in an ordinary
 * browser during development: `pnpm dev`, then open the page outside the app.
 * It serves fixture data and plays back a canned reply, which is enough to
 * look at and click through every screen. It is never part of a build.
 */
import type { AgentEvent, Chat, InboxItem, PrStatus, Repo, Workspace, Thread } from "../types";

type Handler = (event: { event: string; payload: unknown; id: number }) => void;

const callbacks = new Map<number, Handler>();
const listeners = new Map<string, number[]>();
let nextId = 1;

function emit(event: string, payload: unknown) {
  for (const id of listeners.get(event) ?? []) callbacks.get(id)?.({ event, payload, id });
}

const now = Date.now();
const repos: Repo[] = [
  { id: "r1", name: "atlas", path: "/Users/dev/code/atlas", runScript: "pnpm dev", setupScript: "pnpm install" },
  { id: "r2", name: "beacon", path: "/Users/dev/code/beacon", runScript: null, setupScript: null },
];
const workspace = (id: string, repoId: string, name: string, branch: string, extra: Partial<Workspace> = {}): Workspace => ({
  id, repoId, name, branch, path: `/Users/dev/productor/workspaces/${name}`, createdAt: now, archived: false,
  groupId: null, autoPr: false, autoPush: false, linkedPr: null, ...extra,
});
const workspaces: Workspace[] = [
  workspace("w1", "r1", "havana", "george/havana", { groupId: "g1", autoPr: true }),
  workspace("w2", "r1", "lisbon", "george/lisbon", { groupId: "g1" }),
  workspace("w3", "r1", "Review #105800 reject invalid regexes", "george/kigali", { linkedPr: { repo: "northwind/atlas", number: 105800 } }),
  workspace("w4", "r2", "nairobi", "george/nairobi"),
  workspace("w5", "r2", "oslo", "george/oslo", { archived: true }),
];
const chat = (id: string, extra: Partial<Chat>): Chat => ({
  id, agent: "claude", workspaceId: null, repoId: null, cwd: null, title: null, sessionId: "s", createdAt: now,
  turns: 0, groupId: null, plan: false, linkedPr: null, model: null, fast: null, inboxId: null, ...extra,
});
const chats: Chat[] = [
  chat("c1", { workspaceId: "w1", title: "Fix the login redirect loop", turns: 2, lastActive: now - 5 * 60_000 }),
  chat("c2", { workspaceId: "w1", title: "Add tests for the redirect", turns: 1, agent: "codex", lastActive: now - 2 * 3600_000 }),
  chat("c6", { workspaceId: "w1", title: "Review #113716 operator parsing after aliases", turns: 3, lastActive: now - 26 * 3600_000 }),
  chat("c7", { workspaceId: "w1", title: "Why the SSO callback drops the next param", turns: 2, finished: true, lastActive: now - 3 * 86_400_000 }),
  chat("c3", { workspaceId: "w2", title: "Speed up the reports query", turns: 1 }),
  chat("c4", { workspaceId: "w3", title: "Review #105800", turns: 1, inboxId: "i2", linkedPr: { repo: "northwind/atlas", number: 105800 } }),
  chat("c5", { workspaceId: "w4", title: null }),
  chat("q1", { repoId: "r1", cwd: "/Users/dev/code/atlas", title: "Where is the rate limiter configured?", turns: 1 }),
  chat("q2", { repoId: "r1", cwd: "/Users/dev/code/atlas", title: "Review #68930", turns: 1, inboxId: "i1", linkedPr: { repo: "northwind/atlas", number: 68930 } }),
];
const pr = (number: number, title: string, extra: Partial<PrStatus>): PrStatus => ({
  number, title, url: `https://github.com/northwind/atlas/pull/${number}`, state: "OPEN", draft: false, ci: "passing",
  failingChecks: [], review: "review_required", unresolvedThreads: [], mergeable: "mergeable", headSha: "abc", ...extra,
});
const prs: Record<string, PrStatus> = {
  w1: pr(113394, "fix(auth): stop the login redirect loop", { ci: "failing", failingChecks: ["Backend tests", "Lint"], unresolvedThreads: ["t1", "t2"], review: "changes_requested" }),
  w2: pr(113171, "perf(reports): cache ranked breakdowns", { review: "approved" }),
  w3: pr(105800, "fix(rules): reject invalid regexes before they reach the database", { ci: "pending" }),
  q2: pr(68930, "fix(query): let comparisons bind to aliased expressions again", { mergeable: "conflicting" }),
};
const slackAsk = (number: number, author: string, channel: string, text: string, hoursAgo: number, mentionsMe = false) => {
  const ts = `${Math.floor((now - hoursAgo * 3600_000) / 1000)}.000100`;
  return { repo: "northwind/atlas", number, channel, channelId: "C01", author, text, ts, link: `https://slack.com/archives/C01/p${ts.replace(".", "")}`, mentionsMe };
};
const item = (id: string, number: number, title: string, extra: Partial<InboxItem>): InboxItem => ({
  id, kind: "review_request", repo: "northwind/atlas", number, title, author: "ann", url: `https://github.com/northwind/atlas/pull/${number}`,
  chatId: null, status: "new", summary: "", createdAt: now, updatedAt: new Date(now - 3600_000 * number % 90_000_000).toISOString(),
  read: true, direct: false, teams: [], dismissed: false, ...extra,
});
const inbox: InboxItem[] = [
  item("i1", 68930, "fix(query): let comparisons bind to aliased expressions again", { direct: true, chatId: "q2", status: "done", read: false, author: "mira", summary: "Comparisons written after an alias were read as part of the alias, so those queries failed. This teaches the parser to finish the alias first. 3 findings." }),
  item("i2", 105800, "fix(rules): reject invalid regexes before they reach the database", { chatId: "c4", status: "running", author: "tomas", teams: ["Team Rules"] }),
  item("i3", 113716, "fix(query): parse operators after aliases in function arguments", { read: false, author: "ravi", teams: ["hogql"] }),
  item("i4", 100089, "refactor(query): split literal folding helpers", {
    author: "june", teams: ["hogql", "Team Query Performance"],
    slack: [slackAsk(100089, "june", "team-query-performance", "Need a stamp from someone on query perf, it only moves code around :pray:", 20), slackAsk(100089, "june", "query", "Could I get a review on this one? github.com/northwind/atlas/pull/100089", 50)],
  }),
  item("i5", 18375, "docs: add the new retry options to the client guide", { repo: "northwind/docs", author: "docs-bot[bot]" }),
  item("i6", 114020, "fix(billing): stop double-charging on plan downgrade", { direct: true, read: false, author: "lena" }),
  item("i7", 113999, "feat(exports): stream large CSV exports instead of buffering", { author: "omar", teams: ["Team Exports"] }),
  item("i8", 114102, "fix(query): return defaults for missing map keys on the new engine", {
    read: false, author: "thiago", source: "slack",
    slack: [slackAsk(114102, "thiago", "query", "A couple more engine compatibility fixes <> clickhouse:\ngithub.com/northwind/atlas/pull/114102\ngithub.com/northwind/atlas/pull/114103", 3)],
  }),
];

// Some of the inbox has been triaged; the rest waits for the Triage button.
const TRIAGES: Record<string, Partial<NonNullable<InboxItem["triage"]>>> = {
  i1: { priority: "today", effort: "moderate", summary: "Since last month's parser rewrite, a comparison written straight after an alias failed with a syntax error. This makes the parser finish reading the alias first.", reason: "Asked of you by name and an ordinary fix with tests, but nothing is down because of it." },
  i4: { priority: "later", effort: "deep", summary: "Splits the literal-folding helpers out of the query optimiser into their own module, with no change in behaviour.", reason: "A 900-line refactor no one is waiting on, asked of two teams." },
  i5: { priority: "skip", effort: "quick", summary: "Documents the new retry options in the client guide.", reason: "A bot's docs update asked of your team; anyone on it can approve." },
  i6: { priority: "now", effort: "quick", summary: "Customers who downgraded mid-cycle were charged for both plans. This prorates the old plan and skips the second charge, with a test for the downgrade path.", reason: "Asked of you by name, 40 lines, and fixes customers being overcharged right now." },
};
for (const entry of inbox) {
  const t = TRIAGES[entry.id];
  if (t) entry.triage = { status: "done", priority: "", effort: "", summary: "", reason: "", error: "", seenUpdate: entry.updatedAt, at: now, ...t };
}

const assistant = (content: unknown[], usage?: unknown): AgentEvent => ({
  type: "assistant", uuid: crypto.randomUUID(), parent_tool_use_id: null, message: { role: "assistant", content, usage },
});
const toolResult = (id: string, content: string, isError = false, parent: string | null = null): AgentEvent => ({
  type: "user", parent_tool_use_id: parent, message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content, is_error: isError }] },
});
const result = (ms: number): AgentEvent => ({
  type: "result", subtype: "success", is_error: false, duration_ms: ms, modelUsage: { "claude-opus": { contextWindow: 1_000_000 } },
});
const REVIEW = {
  repo: "northwind/atlas",
  number: 68930,
  title: "fix(query): let comparisons bind to aliased expressions again",
  background: "Atlas lets people write report queries like `SELECT price * 2 AS doubled`. The part after `AS` is an *alias*: a nickname for the expression before it. The query parser is the code that reads that text and works out which pieces belong together.",
  change: "Since last month's parser rewrite, a comparison written right after an alias (for example `doubled > 10`) was read as part of the alias itself, so those queries failed with a confusing syntax error. This pull request teaches the parser to finish reading the alias first and then apply the comparison to it.",
  walkthrough: [
    { path: "atlas/query/parser.py", what: "Reads an alias as a complete unit before looking for a comparison after it." },
    { path: "atlas/query/visitor.py", what: "Adds a shortcut for aliases that have the same name as a real column." },
    { path: "atlas/query/tests/test_parser.py", what: "Six new tests covering comparisons after aliases." },
  ],
  findings: [
    { severity: "risk", title: "An alias named after a real column skips the type check", path: "atlas/query/visitor.py", line: 212,
      code: "if alias.name in self.columns:\n    return alias  # already resolved",
      explanation: "The new shortcut assumes that if an alias has the same name as a column, its type is already known. That is not true when the alias renames something else. Example: `SELECT toString(price) AS price` makes `price` text, but later steps would still treat it as a number, so `price > 10` compares text with a number and returns wrong rows without any error.",
      suggestion: "Only take the shortcut when the alias points at the column of the same name; otherwise resolve the type as before." },
    { severity: "question", title: "Is the old error message still reachable?", path: "atlas/query/parser.py", line: 88, code: "",
      explanation: "The message \"unexpected operator after alias\" is still in the file, but I could not find an input that produces it any more. If it is dead, removing it avoids confusing the next reader.", suggestion: "" },
    { severity: "nit", title: "One test name says the opposite of what it checks", path: "atlas/query/tests/test_parser.py", line: 141, code: "def test_alias_rejects_comparison():",
      explanation: "The test asserts that the comparison is accepted.", suggestion: "Rename it to `test_alias_accepts_comparison`." },
  ],
  verdict: "comment",
  reason: "The fix is right, but the shortcut for same-named aliases can silently return wrong results.",
  post: {
    verdict: "pending",
    body: "",
    comments: [{ path: "atlas/query/visitor.py", line: 212, body: "This shortcut also fires when the alias renames something else (`toString(price) AS price`), so later comparisons treat text as a number and return wrong rows. Could it only apply when the alias points at the same column?" }],
  },
  posted: false,
};

const BRIEF = {
  repo: "acme/atlas",
  number: 71204,
  title: "Cache cohort membership per team",
  gist: "Insights filtered by a cohort now read who is in it from a per-team cache instead of working it out on every query, which makes them about 4x faster on large teams.",
  background: "A **cohort** is a saved group of people, like \"users who signed up last week\". When an insight is filtered by one, the query works out who is in the cohort first, every time it runs, which is slow for teams with millions of people.",
  behaviour: [
    { who: "People viewing an insight filtered by a cohort", before: "Each load recomputed the cohort, taking up to 9 seconds on large teams.", after: "Loads read the cached members and take about 2 seconds. A cohort edited in the last few minutes may show its old members until the cache refreshes." },
    { who: "The nightly cohort job", before: "Recalculated cohorts only for the cohorts page.", after: "Also refreshes the cache, so it now runs about 20% longer." },
  ],
  tour: [
    { title: "A cache of who is in each cohort", explanation: "A new table holds each team's cohort members, keyed by cohort and version. Reading a cohort checks it first and falls back to working it out when it is missing.", files: ["atlas/cohorts/cache.py", "atlas/migrations/0412_cohort_cache.py"], kind: "core", look_closely: "Invalidation relies on the cohort's version number, which is not bumped when a cohort's filters are edited through the API." },
    { title: "Queries read from the cache", explanation: "The insight query builder swaps the inline cohort subquery for a lookup on the new table, but only when the cache is fresh for that version.", files: ["atlas/queries/cohort_filter.py"], kind: "core", look_closely: "" },
    { title: "The nightly job fills the cache", explanation: "After recalculating a cohort, the job writes its members to the cache in batches of 10,000.", files: ["atlas/tasks/cohorts.py"], kind: "supporting", look_closely: "" },
    { title: "Query snapshots", explanation: "Regenerated snapshots for the new SQL shape.", files: ["a.ambr", "b.ambr", "c.ambr", "d.ambr", "e.ambr"], kind: "mechanical", look_closely: "" },
  ],
  risks: [
    { level: "high", title: "Cohorts edited through the API keep their old members", explanation: "Editing a cohort's filters with `PATCH /api/cohorts/:id` does not bump its version, so queries keep reading the old cache until the next nightly run. Someone who narrows a cohort sees the old, larger numbers for up to a day.", path: "atlas/api/cohort.py", line: 214, check: "Edit a cohort through the API and query an insight filtered by it; or ask the author whether the API path calls `bump_version`." },
    { level: "medium", title: "The migration locks a busy table", explanation: "Adding the index without `CONCURRENTLY` locks the cohort table while it builds, a few minutes on large instances.", path: "atlas/migrations/0412_cohort_cache.py", line: 18, check: "Check whether the index is created concurrently." },
    { level: "low", title: "The nightly job runs longer", explanation: "Filling the cache adds about 20% to the job.", path: "", line: null, check: "" },
  ],
  blast_radius: "Every query that filters by a cohort goes through the changed builder: insights, funnels, feature flag targeting previews and exports.",
  tests: { covered: "Reading from the cache, falling back when it is missing, and the nightly job writing it.", missing: "Nothing tests that editing a cohort makes the cache stale." },
  focus: "Spend it on the first risk: whether every way of editing a cohort invalidates the cache. The rest is a well-tested swap of one subquery for a lookup.",
  size: { files: 11, meaningful: 4 },
};

const transcripts: Record<string, AgentEvent[]> = {
  c1: [
    { type: "productor_user", text: "Users get stuck in a redirect loop after logging in when the `next` param is another login URL. Can you find and fix it?", attachments: ["/Users/dev/Desktop/redirect-loop.png"] },
    assistant([{ type: "thinking", thinking: "The loop probably comes from not validating `next`. Let me look at how the login view resolves the redirect target before changing anything." }]),
    assistant([{ type: "text", text: "I'll look at how the login view resolves its redirect target." }]),
    assistant([{ type: "tool_use", id: "t1", name: "Grep", input: { pattern: "def get_redirect_url", path: "atlas/" } }]),
    toolResult("t1", "atlas/views/login.py:142:    def get_redirect_url(self):\natlas/utils/redirects.py:18:def get_redirect_url(request):"),
    assistant([{ type: "tool_use", id: "t2", name: "Read", input: { file_path: "/Users/dev/productor/workspaces/havana/atlas/views/login.py" } }]),
    toolResult("t2", "class LoginView(View):\n    ..."),
    assistant([{ type: "tool_use", id: "t3", name: "TodoWrite", input: { todos: [
      { content: "Reproduce the loop with a failing test", status: "completed" },
      { content: "Reject login URLs as redirect targets", status: "in_progress" },
      { content: "Run the auth test suite", status: "pending" },
    ] } }]),
    assistant([{ type: "tool_use", id: "t4", name: "Task", input: { description: "Find every caller of get_redirect_url" } }]),
    { ...assistant([{ type: "tool_use", id: "t4a", name: "Grep", input: { pattern: "get_redirect_url\\(" } }]), parent_tool_use_id: "t4" },
    toolResult("t4a", "3 matches", false, "t4"),
    toolResult("t4", "Three callers: LoginView, SignupView and the SSO callback."),
    assistant([{ type: "tool_use", id: "t5", name: "Edit", input: { file_path: "/Users/dev/productor/workspaces/havana/atlas/views/login.py" } }]),
    toolResult("t5", "Edited."),
    assistant([{ type: "tool_use", id: "t6", name: "Bash", input: { command: "pytest atlas/views/test/test_login.py -k redirect" } }]),
    toolResult("t6", "FAILED test_login.py::test_next_cannot_be_login - AssertionError: 302 != 200\n1 failed, 11 passed", true),
    assistant([{ type: "text", text: "The loop is fixed, with one test still failing that I need to look at.\n\n## What was wrong\n\n`get_redirect_url` accepted any same-origin path as `next`, including `/login` itself, so a logged-in user was sent straight back to the login page.\n\n```python\ndef get_redirect_url(self) -> str:\n    target = self.request.GET.get(\"next\", \"/\")\n    # A login URL as the target would loop forever.\n    if is_login_path(target):\n        return \"/\"\n    return target\n```\n\n| File | Change |\n| --- | --- |\n| `atlas/views/login.py` | Reject login paths as targets |\n| `atlas/utils/redirects.py` | New `is_login_path` helper |\n\nSee the [Django docs on redirects](https://docs.djangoproject.com/en/5.0/topics/http/shortcuts/#redirect) for the general pattern." }], { input_tokens: 4, cache_read_input_tokens: 182_000, cache_creation_input_tokens: 9_000 }),
    result(184_000),
    { type: "productor_snapshot", turn: 1, sha: "abc" },
    { type: "productor_user", text: "Nice. Fix the failing test too.", attachments: [] },
    assistant([{ type: "text", text: "The test expected the old behaviour. I updated it to assert the redirect goes to `/`, and all 12 now pass." }], { input_tokens: 2, cache_read_input_tokens: 201_000, cache_creation_input_tokens: 2_000 }),
    result(41_000),
    { type: "productor_snapshot", turn: 2, sha: "def" },
    { type: "productor_user", text: "Now push it.", attachments: [] },
    assistant([{ type: "text", text: "Committed. Pushing the branch now." }]),
  ],
  c3: [
    { type: "productor_user", text: "The reports query takes 9s on large teams. Profile it.", attachments: [] },
    assistant([{ type: "text", text: "Most of the time goes to the ranked breakdown subquery, which runs once per series." }]),
    result(62_000),
    { type: "productor_user", text: "Cache it per team.", attachments: [] },
    { type: "productor_interrupted" },
  ],
  q1: [
    { type: "productor_user", text: "Where is the rate limiter configured?", attachments: [] },
    assistant([{ type: "text", text: "The rate limiter is configured in `services/limiter/`.\n\n- `src/bucket.rs` holds the token bucket.\n- `config/limits.toml` sets the per-route limits." }]),
    result(9_000),
  ],
  q2: [
    { type: "productor_user", text: "My review has been requested on pull request #68930…", attachments: [] },
    assistant([{ type: "text", text: "Here is my review.\n\n```productor-review\n" + JSON.stringify(REVIEW, null, 1) + "\n```" }]),
    result(120_000),
  ],
  c4: [{ type: "productor_user", text: "My review has been requested on pull request #105800…", attachments: [] }],
  c2: [
    { type: "productor_user", text: "Add tests for the redirect.", attachments: [] },
    assistant([{ type: "tool_use", id: "x1", name: "Shell", input: { command: "pytest -k redirect" } }]),
    toolResult("x1", "12 passed"),
    assistant([{ type: "text", text: "Added three tests covering login, signup and the SSO callback." }]),
    { type: "result", subtype: "success", is_error: false, duration_ms: 75_000, usage: { input_tokens: 36_000 } },
  ],
  c5: [],
};

const DIFF = `diff --git a/atlas/views/login.py b/atlas/views/login.py
index 1111111..2222222 100644
--- a/atlas/views/login.py
+++ b/atlas/views/login.py
@@ -140,9 +140,13 @@ class LoginView(View):
     template_name = "login.html"
 
     def get_redirect_url(self) -> str:
-        return self.request.GET.get("next", "/")
+        target = self.request.GET.get("next", "/")
+        # A login URL as the target would loop forever.
+        if is_login_path(target):
+            return "/"
+        return target
 
     def post(self, request):
         form = LoginForm(request.POST)
diff --git a/atlas/utils/redirects.py b/atlas/utils/redirects.py
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/atlas/utils/redirects.py
@@ -0,0 +1,6 @@
+LOGIN_PATHS = ("/login", "/signup")
+
+
+def is_login_path(path: str) -> bool:
+    """Whether a redirect target would land back on a login page."""
+    return path.split("?")[0].rstrip("/") in LOGIN_PATHS
`;

const comment = (author: string, body: string) => ({ author, body, createdAt: new Date(now - 7200_000).toISOString(), url: "" });
let threads: Thread[] = [
  { id: "t1", path: "atlas/views/login.py", line: 145, side: "RIGHT", resolved: false, outdated: false,
    comments: [comment("mira", "Does this also catch `/login?next=/login`? The query string would make the comparison miss."), comment("tomas", "Same question for a trailing slash.")],
    draft: "Yes to both: `is_login_path` drops the query string and any trailing slash before comparing. I added a test for each in `test_login.py`." },
  { id: "t2", path: "atlas/utils/redirects.py", line: 1, side: "RIGHT", resolved: false, outdated: false,
    comments: [comment("mira", "Should `/logout` be in here too?")], draft: null },
  { id: "t3", path: "atlas/tests/test_login.py", line: 88, side: "RIGHT", resolved: true, outdated: true,
    comments: [comment("tomas", "This test name no longer says what it checks."), comment("george", "Renamed.")], draft: null },
];

const FILES = ["README.md", "package.json", "atlas/views/login.py", "atlas/views/signup.py", "atlas/utils/redirects.py", "atlas/query/planner.py", "frontend/src/scenes/authentication/Login.tsx", "services/limiter/src/bucket.rs"];

const statuses: Record<string, string> = { c1: "awaiting_permission", c4: "running" };

/** Plays back a short canned turn so sending a message does something visible. */
function reply(chatId: string, text: string) {
  transcripts[chatId] ??= [];
  const push = (event: AgentEvent) => {
    transcripts[chatId].push(event);
    emit("agent-event", { chatId, event });
  };
  push({ type: "productor_user", text, attachments: [] });
  emit("chat-status", { chatId, status: "running" });
  const words = "This is the mock backend, so nothing was really run. It streams a reply like this one so the interface can be exercised in a browser.".split(" ");
  emit("agent-event", { chatId, event: { type: "stream_event", event: { type: "message_start" } } });
  words.forEach((word, i) =>
    setTimeout(() => emit("agent-event", { chatId, event: { type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: word + " " } } } }), 60 * i),
  );
  setTimeout(() => {
    push(assistant([{ type: "text", text: words.join(" ") }], { input_tokens: 1200 }));
    push(result(2_000));
    emit("chat-status", { chatId, status: "idle" });
  }, 60 * words.length + 200);
}

let mcpServers: { name: string; config: Record<string, unknown> }[] = [
  { name: "grafana", config: { command: "/Users/dev/.local/bin/mcp-grafana", env: { GRAFANA_URL: "https://grafana.example.com", GRAFANA_API_KEY: "glsa_example" } } },
  { name: "atlas-local", config: { type: "http", url: "http://localhost:8787/mcp", headers: { Authorization: "Bearer example" } } },
  { name: "sentry", config: { type: "http", url: "https://mcp.sentry.dev/mcp" } },
];

let ownAccountSignedIn = false;
let settings: Record<string, unknown> = { useApiKey: false, separateClaudeAccount: false, editor: "code", shareCheckouts: true, fullAuto: false, reviewRules: "", reviewAutoPost: false, voice: "", triageRules: "", reviewAgent: "", reviewModel: "", slackChannels: [] };

const commands: Record<string, (args: Record<string, unknown>) => unknown> = {
  set_settings: (args) => {
    settings = { ...(args.settings as Record<string, unknown>) };
  },
  get_state: () => ({
    repos, workspaces, chats, statuses, prs, inbox: [...inbox],
    background: {
      c2: [
        { id: "a1", kind: "local_agent", description: "Survey the query language surface", progress: "Reading the grammar and the function registry", startedAt: Date.now() - 4 * 60_000 },
        { id: "a2", kind: "local_agent", description: "Mine Slack for things users could not express", progress: null, startedAt: Date.now() - 20_000 },
      ],
    },
    groups: [{ id: "g1", name: "Login fixes" }],
    settings,
    problems: {},
    claudeFastRefused: null,
  }),
  get_transcript: ({ chatId }) => transcripts[chatId as string] ?? [],
  get_diff: () => ({ base: "abc", diff: DIFF, uncommitted: ["atlas/utils/redirects.py"], unpushed: 2 }),
  create_quick_chat: ({ repoId }) => {
    const created = chat("q" + Date.now(), { repoId: repoId as string, cwd: "/Users/dev/code/atlas", title: null });
    chats.push(created);
    return created;
  },
  pr_threads: ({ ownerId }) => (ownerId === "w1" ? threads : []),
  reply_to_thread: ({ threadId, body, resolve }) => {
    threads = threads.map((t) =>
      t.id !== threadId ? t : { ...t, resolved: t.resolved || Boolean(resolve), comments: body ? [...t.comments, comment("george", body as string)] : t.comments },
    );
  },
  submit_review: () => null,
  post_review: ({ chatId, repo, number, verdict }) => {
    const event = { type: "productor_review_posted", repo, number, verdict };
    transcripts[chatId as string]?.push(event);
    emit("agent-event", { chatId, event });
  },
  start_link_review: () => ["q2"],
  delete_inbox_item: ({ itemId }) => {
    const at = inbox.findIndex((i) => i.id === itemId);
    if (at >= 0) inbox[at] = { ...inbox[at], dismissed: true, read: true };
  },
  mark_inbox_read: ({ itemId }) => {
    inbox.forEach((i, at) => {
      if (!itemId || i.id === itemId) inbox[at] = { ...i, read: true };
    });
  },
  start_review: ({ itemId }) => {
    const target = inbox.find((i) => i.id === itemId)!;
    const created = chat("q" + Date.now() + itemId, { repoId: "r1", cwd: "/Users/dev/code/atlas", title: `Review #${target.number}`, turns: 1, inboxId: target.id });
    chats.push(created);
    Object.assign(target, { chatId: created.id, status: "running", read: true });
    return created.id;
  },
  start_brief: ({ itemId }) => {
    const at = inbox.findIndex((i) => i.id === itemId);
    const target = inbox[at];
    const created = chat("b" + Date.now() + itemId, { repoId: "r1", cwd: "/Users/dev/code/atlas", title: `Brief #${target.number}`, turns: 1, inboxId: target.id, linkedPr: { repo: target.repo, number: target.number } });
    chats.push(created);
    transcripts[created.id] = [{ type: "productor_user", text: `Brief me on pull request #${target.number}…`, attachments: [] }];
    inbox[at] = { ...target, chatId: created.id, brief: "running", read: true };
    statuses[created.id] = "running";
    setTimeout(() => {
      for (const event of [
        assistant([{ type: "text", text: "Here is the brief.\n\n```productor-brief\n" + JSON.stringify({ ...BRIEF, number: target.number, title: target.title }, null, 1) + "\n```" }]),
        result(140_000),
      ]) {
        transcripts[created.id].push(event);
        emit("agent-event", { chatId: created.id, event });
      }
      statuses[created.id] = "idle";
      emit("chat-status", { chatId: created.id, status: "idle" });
      const now = inbox.findIndex((i) => i.id === itemId);
      inbox[now] = { ...inbox[now], brief: "ready", summary: BRIEF.gist, read: false };
      emit("inbox-changed", { notify: [] });
    }, 1500);
    return created.id;
  },
  triage_inbox: ({ again }) => {
    // Items are replaced rather than changed, as fresh state from the backend would be.
    const blank = { priority: "", effort: "", summary: "", reason: "", error: "", seenUpdate: "", at: 0 } as const;
    const set = (id: string, triage: InboxItem["triage"]) => {
      const at = inbox.findIndex((i) => i.id === id);
      inbox[at] = { ...inbox[at], triage };
    };
    const todo = inbox.filter((i) => again || !i.triage || i.triage.status === "failed" || i.triage.seenUpdate !== i.updatedAt);
    for (const i of todo) set(i.id, { ...(i.triage ?? blank), status: "running" });
    todo.forEach((i, n) =>
      setTimeout(() => {
        set(i.id, { status: "done", priority: n % 2 ? "later" : "today", effort: "moderate", summary: `What “${i.title}” does, in a sentence or two.`, reason: "Why it got this priority, naming the deciding facts.", error: "", seenUpdate: i.updatedAt, at: Date.now() });
        emit("inbox-changed", { notify: [] });
      }, 1200 * (n + 1)),
    );
    return todo.length;
  },
  list_voices: () => ["Samantha", "Daniel", "Karen", "Zoe (Premium)"],
  preview_voice: () => null,
  list_files: () => FILES,
  list_chat_files: () => FILES,
  read_file: ({ path }) => `# ${path}\n\ndef example():\n    return "mock file contents"\n`,
  antigravity_models: () => [
    { id: "gemini-4-neon-high", label: "Gemini 4 Neon (High)" },
    { id: "gemini-3.8-flash-medium", label: "Gemini 3.8 Flash (Medium)" },
    { id: "claude-opus-5-5-high", label: "Claude Opus 5.5 (High)" },
  ],
  claude_models: () => [
    { id: "opus", label: "Opus 5.5", description: "For complex work and everyday tasks", more: false },
    { id: "claude-fable-5-2", label: "Fable 5.2", description: "For your toughest challenges", more: false },
    { id: "sonnet", label: "Sonnet 5.5", description: "Most efficient for simpler tasks", more: false },
    { id: "haiku", label: "Haiku 5.5", description: "Fastest for quick answers", more: false },
    { id: "claude-opus-4-8", label: "Opus 4.8", description: "Best for everyday, complex tasks", more: true },
  ],
  claude_account: () => {
    const separate = Boolean(settings.separateClaudeAccount);
    const loggedIn = !separate || ownAccountSignedIn;
    return {
      separate,
      folder: separate ? "~/productor/claude" : "~/.claude",
      status: {
        loggedIn,
        method: loggedIn ? "claude.ai" : "none",
        email: loggedIn ? (separate ? "you@work.example" : "you@example.com") : null,
        org: loggedIn ? (separate ? "Example Inc" : null) : null,
        plan: loggedIn ? (separate ? "team" : "max") : null,
        apiKeySource: null,
      },
    };
  },
  claude_login: () => new Promise((done) => setTimeout(() => done((ownAccountSignedIn = true) && undefined), 1500)),
  claude_logout: () => {
    ownAccountSignedIn = false;
  },
  agent_defaults: () => ({ claudeModel: "opus", codexModel: "gpt-5", codexFast: true }),
  search_chats: ({ query }) => [{ chatId: "c1", who: "agent", snippet: `…the loop is fixed, with one test matching “${query}”…` }],
  send_message: ({ chatId, text }) => void reply(chatId as string, text as string),
  term_open: () => {
    const id = crypto.randomUUID();
    setTimeout(() => emit("term-output", { id, data: btoa("~/productor/workspaces/havana (george/havana) $ pnpm test auth\r\n\r\n ✓ 12 passed\r\n\r\n$ ".replace(/✓/g, "ok")) }), 150);
    return id;
  },
  my_pull_requests: () => {
    const related = (chatId: string, workspaceId: string | null, workspaceName: string | null, title: string, reason: string, onBranch: boolean) =>
      ({ chatId, workspaceId, workspaceName, title, reason, onBranch, canAct: workspaceId !== null, lastActive: now });
    const state = (extra: object) => ({ ci: "passing", approvedBy: [], changesRequestedBy: [], waitingOn: [], unresolvedThreads: 0, conflicting: false, ready: false, ...extra });
    return [
      { repo: "northwind/atlas", number: 113394, title: "fix(auth): stop the login redirect loop", url: "https://github.com/northwind/atlas/pull/113394", draft: false, updatedAt: new Date(now - 1800_000).toISOString(), branch: "george/login-loop",
        state: state({ ci: "failing", changesRequestedBy: ["mira"], unresolvedThreads: 2 }),
        related: [related("c1", "w1", "havana", "Fix the login redirect loop", "Opened this PR", true), related("c2", "w1", "havana", "Add tests for the redirect", "Mentions it 3 times", true), related("q1", null, null, "Where is the rate limiter", "Mentions it once", false)] },
      { repo: "northwind/atlas", number: 113171, title: "perf(reports): cache ranked breakdowns", url: "https://github.com/northwind/atlas/pull/113171", draft: false, updatedAt: new Date(now - 7200_000).toISOString(), branch: "george/cache-breakdowns",
        state: state({ approvedBy: ["tomas"], ready: true }),
        related: [related("c3", "w2", "lisbon", "Cache ranked breakdowns", "Created or pushed its branch", false)] },
      { repo: "northwind/atlas", number: 112578, title: "feat(query): share cached plans behind a flag", url: "https://github.com/northwind/atlas/pull/112578", draft: false, updatedAt: new Date(now - 86_400_000).toISOString(), branch: "feat/shared-plans",
        state: state({ waitingOn: ["hogql", "ravi"] }),
        related: [] },
    ];
  },
  my_pr_action: () => null,
  health: () => [
    { name: "Git", ok: true, detail: "git version 2.50.1", fix: "" },
    { name: "Claude Code", ok: true, detail: "2.1.294 (Claude Code)", fix: "" },
    { name: "Codex", ok: true, detail: "Logged in using ChatGPT", fix: "" },
    { name: "GitHub CLI", ok: false, detail: "You are not logged into any GitHub hosts.", fix: "Needed for the inbox and pull requests: install gh and run `gh auth login`." },
  ],
  agent_worktrees: () => [
    { path: "/Users/you/productor/workspaces/posthog/havana/.claude/worktrees/agent-a29741f6", repo: "/repo", workspaceId: workspaces[0]?.id ?? null, branch: "feat/batch-execution", kb: 4_300_000, changed: 0, untracked: 0, unpushed: 0, inUse: false, safe: true, touched: Date.now() - 86_400_000 },
    { path: "/Users/you/productor/workspaces/posthog/havana-sql", repo: "/repo", workspaceId: workspaces[0]?.id ?? null, branch: "fix/shared-subquery", kb: 8_600_000, changed: 3, untracked: 1, unpushed: 2, inUse: false, safe: false, touched: Date.now() - 3_600_000 },
  ],
  remove_worktrees: () => new Promise((done) => setTimeout(() => done([]), 800)),
  storage: () => [
    { workspaceId: "w1", name: "havana", path: "/Users/dev/productor/workspaces/havana", kb: 7_024_000 },
    { workspaceId: null, name: "atlas (shared read-only checkout)", path: "/Users/dev/productor/quick/atlas", kb: 6_900_000 },
    { workspaceId: "w4", name: "nairobi", path: "/Users/dev/productor/workspaces/nairobi", kb: 48_200 },
  ],
  mcp_servers: () => mcpServers,
  mcp_check: () =>
    new Promise((done) =>
      setTimeout(
        () =>
          done([
            ...mcpServers.map((s, i) => ({ name: s.name, target: "", state: ["connected", "failed", "needs_auth"][i % 3], detail: i % 3 === 1 ? "ECONNREFUSED: Unable to connect." : "" })),
            { name: "claude.ai Slack", target: "https://mcp.slack.com/mcp", state: "connected", detail: "" },
            { name: "claude.ai Linear", target: "https://mcp.linear.app/mcp", state: "needs_auth", detail: "" },
            { name: "plugin:engineering:gmail", target: "(HTTP)", state: "off", detail: "Not configured" },
          ]),
        1200,
      ),
    ),
  mcp_save: ({ name, config, replaces }) => {
    mcpServers = [...mcpServers.filter((s) => s.name !== replaces), { name: name as string, config: config as Record<string, unknown> }];
  },
  mcp_remove: ({ name }) => {
    mcpServers = mcpServers.filter((s) => s.name !== name);
  },
  mcp_login: () => new Promise((done) => setTimeout(done, 1500)),
  "plugin:dialog|confirm": () => true,
  "plugin:app|version": () => "0.1.0",
  "plugin:updater|check": () => null,
  "plugin:dialog|open": () => null,
  "plugin:notification|is_permission_granted": () => true,
};

Object.assign(window, {
  __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback(callback: Handler) {
      const id = nextId++;
      callbacks.set(id, callback);
      return id;
    },
    async invoke(command: string, args: Record<string, unknown> = {}) {
      if (command === "plugin:event|listen") {
        const event = args.event as string;
        listeners.set(event, [...(listeners.get(event) ?? []), args.handler as number]);
        return args.handler;
      }
      return commands[command]?.(args) ?? null;
    },
  },
  __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
});

// Things only a running agent produces: something waiting on the user.
setTimeout(() => {
  emit("agent-event", { chatId: "c1", event: { type: "control_request", request_id: "p1", request: { subtype: "can_use_tool", tool_name: "Bash", input: { command: "git push -u origin george/havana" } } } });
  emit("agent-commands", { chatId: "c1", commands: [
    { name: "review", description: "Review the current changes" },
    { name: "code-review", description: "Review a diff or pull request for bugs" },
    { name: "simplify", description: "Clean up the changed code" },
  ] });
}, 400);

/** For scripting scenes from the browser console. */
Object.assign(window, {
  __mock: {
    emit,
    ask: (chatId: string) => emit("agent-event", { chatId, event: { type: "control_request", request_id: "q" + Date.now(), request: { subtype: "can_use_tool", tool_name: "AskUserQuestion", input: { questions: [{ question: "Which approach should I take?", header: "Approach", multiSelect: false, options: [{ label: "Reject in the view", description: "Smallest change, one file" }, { label: "Validate in middleware", description: "Covers every entry point" }] }] } } } }),
    plan: (chatId: string) => emit("agent-event", { chatId, event: { type: "control_request", request_id: "x" + Date.now(), request: { subtype: "can_use_tool", tool_name: "ExitPlanMode", input: { plan: "1. Add `is_login_path` to `redirects.py`.\n2. Use it in `LoginView.get_redirect_url`.\n3. Add a regression test." } } } }),
  },
});
