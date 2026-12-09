import { getVersion } from "@tauri-apps/api/app";
import { confirm } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api } from "../api";
import { useStore } from "../store";
import { AGENT_NAMES, type AgentKind, type AgentWorktree, type ClaudeAccount, type HealthCheck, type Repo, type StorageEntry } from "../types";
import { useUi, type Theme } from "../ui";
import { checkForUpdates } from "../updates";
import { McpSettings } from "./McpSettings";
import { forgetClaudeModels, ModelOptions, useModels } from "./ModelPicker";
import { SidebarToggle } from "./SidebarToggle";

const SHORTCUTS: [string, string][] = [
  ["⌘K", "Command palette: go anywhere, run an action, search conversations"],
  ["⌘1 to ⌘9", "Switch to a workspace by its position in the sidebar"],
  ["⌘⇧[ and ⌘⇧]", "Previous and next chat in the workspace"],
  ["⌘T", "New chat in the workspace"],
  ["⌘N", "New workspace in the current repository"],
  ["⌘L", "Focus the message box"],
  ["⌘F", "Find in the chat"],
  ["⌘B", "Show or hide the sidebar"],
  ["⌘J", "Show or hide the side panel"],
  ["⌘,", "Settings"],
  ["⌘+ and ⌘−", "Zoom in and out; ⌘0 goes back to actual size"],
  ["j / k, r, b, ↵, o, x, t", "In the inbox: move, start a review, brief me on it, open its chat, open on GitHub, remove, triage"],
];

/** A text field that saves when focus leaves it, if its value changed. */
function SavedField(props: { label: string; hint?: string; value: string; placeholder?: string; mono?: boolean; onSave: (value: string) => void }) {
  const [text, setText] = useState(props.value);
  useEffect(() => setText(props.value), [props.value]);
  return (
    <label>
      {props.label}
      <input
        className={props.mono ? "mono" : ""}
        spellCheck={false}
        value={text}
        placeholder={props.placeholder}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => text.trim() !== props.value && props.onSave(text.trim())}
        onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
      />
      {props.hint && <span className="hint">{props.hint}</span>}
    </label>
  );
}

function RepoScripts({ repo }: { repo: Repo }) {
  const { refresh, reportError } = useStore.getState();
  const save = (call: Promise<void>) => call.then(refresh, reportError);
  return (
    <fieldset>
      <legend>{repo.name}</legend>
      <SavedField
        mono
        label="Setup script"
        value={repo.setupScript ?? ""}
        placeholder="pnpm install && cp $PRODUCTOR_REPO/.env ."
        hint="Runs in a terminal tab in every new workspace, fork and promoted chat. $PRODUCTOR_REPO is the main repository's path."
        onSave={(script) => save(api.setSetupScript(repo.id, script || null))}
      />
      <SavedField
        mono
        label="Run script"
        value={repo.runScript ?? ""}
        placeholder="pnpm dev"
        hint="What the Run button in the terminal panel starts."
        onSave={(script) => save(api.setRunScript(repo.id, script || null))}
      />
    </fieldset>
  );
}

function size(kb: number): string {
  if (kb >= 1_000_000) return `${(kb / 1_048_576).toFixed(1)} GB`;
  if (kb >= 1000) return `${Math.round(kb / 1024)} MB`;
  return `${kb} KB`;
}

/** Whether each tool Productor drives is installed and logged in. */
function Health() {
  const [checks, setChecks] = useState<HealthCheck[] | null>(null);
  const problems = useStore((s) => s.problems);
  const run = () => {
    setChecks(null);
    api.health().then(setChecks, () => setChecks([]));
  };
  useEffect(run, []);
  return (
    <section className="form">
      <h2>Health</h2>
      {checks === null && <span className="hint">Checking…</span>}
      {checks && (
        <ul className="health">
          {checks.map((check) => (
            <li key={check.name}>
              <span className={`dot ${check.ok ? "done" : "failed"}`} aria-hidden />
              <span className="health-text">
                <strong>{check.name}</strong> <span className="hint">{check.detail}</span>
                {check.fix && <span className="health-fix">{check.fix}</span>}
              </span>
            </li>
          ))}
        </ul>
      )}
      {Object.entries(problems).map(([what, problem]) => (
        <p key={what} className="panel-error left">
          {what === "inbox" ? "Checking for review requests is failing" : "Checking pull requests is failing"}: {problem}
        </p>
      ))}
      <div className="form-actions">
        <button className="button small" disabled={checks === null} onClick={run}>
          Check again
        </button>
      </div>
    </section>
  );
}

/** The running version, and a way to look for a newer one now. */
function Updates() {
  const [version, setVersion] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  useEffect(() => {
    getVersion().then(setVersion, () => {});
  }, []);
  const run = async () => {
    setChecking(true);
    setResult(null);
    try {
      const found = await checkForUpdates();
      setResult(
        found.kind === "latest"
          ? "You have the latest version."
          : found.kind === "offered"
            ? `Productor ${found.version} is available.`
            : null,
      );
    } catch (e) {
      setResult(`Couldn't check for updates: ${e}`);
    } finally {
      setChecking(false);
    }
  };
  return (
    <section className="form">
      <h2>Updates</h2>
      <span className="hint">
        {version ? `You have Productor ${version}. ` : ""}New versions are checked for when the app opens and every few hours.
      </span>
      {result && <span className="hint">{result}</span>}
      <div className="form-actions">
        <button className="button small" disabled={checking} onClick={run}>
          {checking ? "Checking…" : "Check for updates"}
        </button>
      </div>
    </section>
  );
}

/** What stands between a worktree and removing it without a second thought. */
function worktreeState(wt: AgentWorktree): string {
  if (wt.inUse) return "its workspace's agent is at work";
  const parts = [
    wt.changed > 0 && `${wt.changed} changed file${wt.changed === 1 ? "" : "s"}`,
    wt.untracked > 0 && `${wt.untracked} new file${wt.untracked === 1 ? "" : "s"}`,
    wt.unpushed === null ? "couldn't tell if pushed" : wt.unpushed > 0 && `${wt.unpushed} commit${wt.unpushed === 1 ? "" : "s"} not pushed`,
  ].filter(Boolean);
  return parts.length ? parts.join(", ") : "nothing unsaved";
}

/** Disk used by each workspace, largest first, with a way to free it. */
function Storage() {
  const [entries, setEntries] = useState<StorageEntry[] | null>(null);
  const [worktrees, setWorktrees] = useState<AgentWorktree[] | null>(null);
  const [measuring, setMeasuring] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const [kept, setKept] = useState<string[]>([]);
  const workspaces = useStore((s) => s.workspaces);
  const { archiveWorkspace, reportError } = useStore.getState();
  const measure = () => {
    setMeasuring(true);
    Promise.all([api.storage().then(setEntries), api.agentWorktrees().then(setWorktrees)])
      .catch(reportError)
      .finally(() => setMeasuring(false));
  };
  const remove = async (list: AgentWorktree[], what: string) => {
    const risky = list.filter((wt) => !wt.safe);
    if (risky.length > 0) {
      const ok = await confirm(
        `${risky.map((wt) => `${wt.path.split("/").pop()}: ${worktreeState(wt)}`).join("\n")}\n\n` +
          "Changes that aren't committed will be kept in git under refs/productor/removed/, and commits stay on their branch.",
        { title: "Remove this worktree?", kind: "warning", okLabel: "Remove" },
      );
      if (!ok) return;
    }
    setRemoving(what);
    try {
      const refs = await api.removeWorktrees(list.map(({ repo, path }) => ({ repo, path })));
      setKept((k) => [...k, ...refs]);
      setWorktrees((wts) => wts?.filter((wt) => !list.some((gone) => wt.path === gone.path || wt.path.startsWith(gone.path + "/"))) ?? null);
    } catch (e) {
      reportError(e);
    } finally {
      setRemoving(null);
    }
  };
  const total = entries?.reduce((sum, e) => sum + e.kb, 0) ?? 0;
  const safe = worktrees?.filter((wt) => wt.safe) ?? [];
  const roomName = (id: string | null) => workspaces.find((w) => w.id === id)?.name;
  return (
    <section className="form">
      <h2>Storage</h2>
      <span className="hint">
        Archiving a workspace frees its space; its branch and uncommitted work are kept and it can
        be restored below. Sizes count shared files in full, so workspaces that share a checkout
        take less than the total suggests.
      </span>
      {entries && (
        <ul className="member-list">
          {entries.map((entry) => (
            <li key={entry.path} className="automation">
              <span className="automation-text">
                <span className="member-name">{entry.name}</span>
                <span className="member-detail">{entry.path}</span>
              </span>
              <strong className="storage-size">{size(entry.kb)}</strong>
              {entry.workspaceId && (
                <button
                  className="button small"
                  onClick={async () => {
                    await archiveWorkspace(entry.workspaceId!);
                    measure();
                  }}
                >
                  Archive
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {worktrees && worktrees.length > 0 && (
        <>
          <h3>Worktrees agents made</h3>
          <span className="hint">
            Agents make these for subagents and side branches, and each installs its dependencies afresh. Their
            workspace&apos;s size above includes the ones inside it. Removing one keeps its branch, and any changes
            that aren&apos;t committed are saved in git first.
          </span>
          <ul className="member-list">
            {worktrees.map((wt) => (
              <li key={wt.path} className="automation">
                <span className="automation-text">
                  <span className="member-name">{wt.branch}</span>
                  <span className="member-detail">
                    {roomName(wt.workspaceId) ? `from ${roomName(wt.workspaceId)} · ` : ""}
                    {worktreeState(wt)} · {wt.path.split("/workspaces/").pop()}
                  </span>
                </span>
                <strong className="storage-size">{size(wt.kb)}</strong>
                <button
                  className="button small"
                  disabled={wt.inUse || removing !== null}
                  title={wt.inUse ? "Wait for the agent to finish" : undefined}
                  onClick={() => remove([wt], wt.path)}
                >
                  {removing === wt.path ? "Removing…" : "Remove"}
                </button>
              </li>
            ))}
          </ul>
          {kept.length > 0 && (
            <span className="hint">
              Changes kept in git as <code>{kept.join(", ")}</code>.
            </span>
          )}
        </>
      )}
      {worktrees && worktrees.length === 0 && <span className="hint">No worktrees made by agents.</span>}
      <div className="form-actions">
        {entries && <span className="hint">{size(total)} in total</span>}
        <span className="spacer" />
        {safe.length > 0 && (
          <button className="button small" disabled={removing !== null} onClick={() => remove(safe, "safe")}>
            {removing === "safe"
              ? "Removing…"
              : `Remove ${safe.length} safe worktree${safe.length === 1 ? "" : "s"} (${size(safe.reduce((n, wt) => n + wt.kb, 0))})`}
          </button>
        )}
        <button className="button small" disabled={measuring} onClick={measure}>
          {measuring ? "Measuring…" : entries ? "Measure again" : "Measure"}
        </button>
      </div>
    </section>
  );
}

/** Who Claude agents run as: the terminal's account, or one of Productor's own. */
function ClaudeAccountSettings() {
  const settings = useStore((s) => s.settings);
  const { setSettings } = useStore.getState();
  const [account, setAccount] = useState<ClaudeAccount | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const read = () => {
    setAccount(null);
    api.claudeAccount().then(setAccount, (e) => setError(String(e)));
  };
  useEffect(read, [settings.separateClaudeAccount, settings.useApiKey]);

  const act = async (what: string, call: () => Promise<unknown>) => {
    setBusy(what);
    setError(null);
    try {
      await call();
      forgetClaudeModels();
      read();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  };
  const choose = (separate: boolean) =>
    act("switch", () => setSettings({ ...settings, separateClaudeAccount: separate }));

  const status = account?.status;
  const who = !status
    ? "Checking…"
    : status.loggedIn
      ? status.method === "api_key"
        ? `An API key from ${status.apiKeySource ?? "the environment"}`
        : [status.email, status.org && !status.org.endsWith("'s Organization") ? status.org : null, status.plan && `${status.plan} plan`]
            .filter(Boolean)
            .join(" · ") || "Signed in"
      : "Not signed in";

  return (
    <section className="form">
      <h2>Claude account</h2>
      <label className="check">
        <input type="radio" name="claude-account" checked={!settings.separateClaudeAccount} disabled={busy !== null} onChange={() => choose(false)} />
        The same account as <code>claude</code> in my terminal
      </label>
      <label className="check">
        <input type="radio" name="claude-account" checked={settings.separateClaudeAccount} disabled={busy !== null} onChange={() => choose(true)} />
        An account of Productor&apos;s own, such as a work account
      </label>
      <span className="hint">
        {settings.separateClaudeAccount
          ? "Your terminal stays on its own account. Settings, skills, plugins and chat history are shared with it; the sign-in, MCP servers and your organisation's policies are this account's own. Productor's terminals use this account too."
          : "Agents run as whoever is signed in to Claude Code."}
      </span>
      <ul className="health">
        <li>
          <span className={`dot ${status?.loggedIn ? "done" : status ? "failed" : ""}`} aria-hidden />
          <span className="health-text">
            <strong>{who}</strong> {account && <span className="hint mono">{account.folder}</span>}
          </span>
        </li>
      </ul>
      {error && <p className="panel-error left">{error}</p>}
      {settings.separateClaudeAccount && (
        <div className="form-actions">
          <button className="button small" disabled={busy !== null} onClick={() => act("login", () => api.claudeLogin(false))}>
            {busy === "login" ? "Finish signing in in your browser…" : status?.loggedIn ? "Switch account…" : "Sign in…"}
          </button>
          <button className="button small" disabled={busy !== null} onClick={() => act("sso", () => api.claudeLogin(true))}>
            {busy === "sso" ? "Finish signing in in your browser…" : "Sign in with SSO…"}
          </button>
          <span className="spacer" />
          {status?.loggedIn && status.method !== "api_key" && (
            <button className="button small" disabled={busy !== null} onClick={() => act("logout", api.claudeLogout)}>
              Sign out
            </button>
          )}
        </div>
      )}
      <label className="check">
        <input
          type="checkbox"
          checked={settings.useApiKey}
          onChange={(e) => setSettings({ ...settings, useApiKey: e.target.checked })}
        />
        Let Claude use an API key from my shell environment
      </label>
      <span className="hint">
        Off, Claude runs on the signed-in account even when ANTHROPIC_API_KEY is set. On, that key is billed instead.
      </span>
    </section>
  );
}

export function SettingsView() {
  const settings = useStore((s) => s.settings);
  const repos = useStore((s) => s.repos);
  const workspaces = useStore((s) => s.workspaces);
  const theme = useUi((s) => s.theme);
  const { setSettings, restoreWorkspace } = useStore.getState();
  const [restoring, setRestoring] = useState<string | null>(null);
  const archived = workspaces.filter((w) => w.archived).reverse();

  return (
    <div className="chat">
      <header className="chat-header" data-tauri-drag-region>
        <SidebarToggle whenSidebar="hidden" />
        <div className="chat-heading" data-tauri-drag-region>
          <strong>Settings</strong>
        </div>
      </header>
      <div className="transcript">
        <div className="transcript-inner settings">
          <Health />
          <Updates />

          <section className="form">
            <h2>Appearance</h2>
            <label>
              Theme
              <select value={theme} onChange={(e) => useUi.getState().setTheme(e.target.value as Theme)}>
                <option value="system">Match the system</option>
                <option value="light">Light</option>
                <option value="dark">Dark</option>
              </select>
            </label>
          </section>

          <ClaudeAccountSettings />

          <section className="form">
            <h2>Agents</h2>
            <span className="hint">
              The agent, model and fast mode are chosen in each chat's message box; new chats start
              with what you picked last.
            </span>
            <SavedField
              mono
              label="Editor command"
              value={settings.editor}
              placeholder="code"
              hint="Used by “Open in editor” on a workspace, for example code, cursor or zed."
              onSave={(editor) => setSettings({ ...settings, editor })}
            />
          </section>

          <McpSettings />

          <section className="form">
            <h2>Repositories</h2>
            {repos.length === 0 && <span className="hint">No repositories added yet.</span>}
            {repos.map((repo) => (
              <RepoScripts key={repo.id} repo={repo} />
            ))}
          </section>

          <ReviewRules />

          <VoicePicker />

          <section className="form">
            <h2>Permissions</h2>
            <label className="check">
              <input
                type="checkbox"
                checked={settings.fullAuto}
                onChange={(e) => setSettings({ ...settings, fullAuto: e.target.checked })}
              />
              Full auto: never ask before using a tool
            </label>
            <span className="hint">
              Agents edit files, run commands, push, merge and use your connected apps (Slack,
              Notion and the rest) without asking, in workspaces, quick chats and reviews alike.
              Questions they ask you and plans they put up for approval still wait for you.
              Turning it on also approves anything waiting now.
            </span>
          </section>

          <section className="form">
            <h2>Workspaces</h2>
            <label className="check">
              <input
                type="checkbox"
                checked={settings.shareCheckouts}
                onChange={(e) => setSettings({ ...settings, shareCheckouts: e.target.checked })}
              />
              Start new workspaces from a copy of an existing checkout
            </label>
            <span className="hint">
              A new workspace begins with the installed dependencies and build output of another
              checkout of the same repository, so there is usually nothing to install. The copy
              shares disk space with the original until either side changes a file. Off, each
              workspace starts as a plain checkout.
            </span>
          </section>

          <Storage />

          <section className="form">
            <h2>Archived workspaces</h2>
            {archived.length === 0 && <span className="hint">Nothing archived.</span>}
            <ul className="member-list">
              {archived.map((ws) => (
                <li key={ws.id} className="automation">
                  <span className="automation-text">
                    <span className="member-name">{ws.name}</span>
                    <span className="member-detail">
                      {repos.find((r) => r.id === ws.repoId)?.name} · {ws.branch}
                    </span>
                  </span>
                  <button
                    className="button small"
                    disabled={restoring !== null}
                    title="Check the branch out again, with any uncommitted work it had when archived"
                    onClick={async () => {
                      setRestoring(ws.id);
                      await restoreWorkspace(ws.id);
                      setRestoring(null);
                    }}
                  >
                    {restoring === ws.id ? "Restoring…" : "Restore"}
                  </button>
                </li>
              ))}
            </ul>
          </section>

          <section className="form">
            <h2>Keyboard shortcuts</h2>
            <dl className="shortcuts">
              {SHORTCUTS.map(([keys, what]) => (
                <div key={keys}>
                  <dt>{keys}</dt>
                  <dd>{what}</dd>
                </div>
              ))}
            </dl>
          </section>
        </div>
      </div>
    </div>
  );
}

/** Which agent and model reviews run on. */
function ReviewAgent() {
  const settings = useStore((s) => s.settings);
  const setSettings = useStore((s) => s.setSettings);
  const agent: AgentKind = settings.reviewAgent || "claude";
  const models = useModels(agent);
  const known = models.some((m) => m.id === settings.reviewModel);
  return (
    <>
      <label htmlFor="review-agent">Review with</label>
      <span className="review-agent">
        <select
          id="review-agent"
          value={agent}
          onChange={(e) =>
            // Model names belong to one agent, so a change of agent starts from its default.
            setSettings({ ...settings, reviewAgent: e.target.value as AgentKind, reviewModel: "" })
          }
        >
          {(Object.keys(AGENT_NAMES) as AgentKind[]).map((kind) => (
            <option key={kind} value={kind}>
              {AGENT_NAMES[kind]}
            </option>
          ))}
        </select>
        <select
          aria-label="Review model"
          value={settings.reviewModel}
          onChange={(e) => setSettings({ ...settings, reviewModel: e.target.value })}
        >
          <option value="">Default model</option>
          <ModelOptions models={models} />
          {settings.reviewModel && !known && <option value={settings.reviewModel}>{settings.reviewModel}</option>}
        </select>
      </span>
      <span className="hint">
        New reviews, from the inbox and from Review (⌘R), start on this agent and model. A review you ask for in an
        ordinary chat uses that chat&apos;s agent.
      </span>
    </>
  );
}

/** What triage follows until the user writes their own; kept in step with triage.rs. */
const TRIAGE_DEFAULT = `Review now: asked of me by name and small enough to get through quickly, re-requests after I already reviewed, or anything someone is blocked on (a fix for something broken, a hotfix, a release, a pull request others are stacked on), and anything people asked for in Slack, which they raise when they need it soon.
Review today: ordinary features and fixes asked of me or my team that are ready for review.
Can wait: big or exploratory changes and refactors no one is waiting on, and team requests others on the team are likely to pick up.
Probably skip: drafts, failing checks or merge conflicts (the author has work to do first), already approved by someone else on a team request, and bot dependency bumps.
When I was only asked because my team owns a small part of a change someone else has already approved, judge priority and effort on that part alone.`;

/** How the user wants pull requests reviewed. Saved when the box loses focus. */
function ReviewRules() {
  const settings = useStore((s) => s.settings);
  const setSettings = useStore((s) => s.setSettings);
  const [rules, setRules] = useState(settings.reviewRules);
  useEffect(() => setRules(settings.reviewRules), [settings.reviewRules]);
  const [triage, setTriage] = useState(settings.triageRules);
  useEffect(() => setTriage(settings.triageRules), [settings.triageRules]);
  return (
    <section className="form">
      <h2>Reviews</h2>
      <label htmlFor="review-rules">Your review rules</label>
      <textarea
        id="review-rules"
        rows={5}
        value={rules}
        onChange={(e) => setRules(e.target.value)}
        onBlur={() => rules !== settings.reviewRules && void setSettings({ ...settings, reviewRules: rules })}
      />
      <span className="hint">
        Every review follows these: the ones you start with Review (⌘R), the ones from your inbox, and any chat where
        you ask an agent to review a pull request.
      </span>
      <label className="check">
        <input
          type="checkbox"
          checked={settings.reviewAutoPost}
          onChange={(e) => setSettings({ ...settings, reviewAutoPost: e.target.checked })}
        />
        Post reviews to GitHub without asking
      </label>
      <span className="hint">
        Off, the review page shows exactly what would be posted, and one click posts it. On, the agent approves or
        comments by itself as your rules say.
      </span>
      <ReviewAgent />
      <label htmlFor="triage-rules">How to triage your review requests</label>
      <textarea
        id="triage-rules"
        rows={6}
        placeholder={TRIAGE_DEFAULT}
        value={triage}
        onChange={(e) => setTriage(e.target.value)}
        onBlur={() => triage !== settings.triageRules && void setSettings({ ...settings, triageRules: triage })}
      />
      <span className="hint">
        Triage in the inbox sorts each pull request into Review now, Review today, Can wait or Probably skip by these.
        Left empty, it follows the rules shown.
      </span>
      <SlackChannels />
    </section>
  );
}

/** Channel names as the user typed them: commas or spaces between, # optional. */
const channelsFrom = (text: string) =>
  [...new Set(text.split(/[\s,]+/).map((c) => c.trim().replace(/^#/, "").toLowerCase()).filter(Boolean))];

/** Slack channels where people post pull requests that need a review. Saved when the box loses focus. */
function SlackChannels() {
  const settings = useStore((s) => s.settings);
  const setSettings = useStore((s) => s.setSettings);
  const saved = (settings.slackChannels ?? []).map((c) => `#${c}`).join(", ");
  const [text, setText] = useState(saved);
  useEffect(() => setText(saved), [saved]);
  const save = () => {
    const channels = channelsFrom(text);
    if (channels.join() !== (settings.slackChannels ?? []).join()) void setSettings({ ...settings, slackChannels: channels });
    else setText(saved);
  };
  return (
    <>
      <label htmlFor="slack-channels">Slack channels to watch for review requests</label>
      <input
        id="slack-channels"
        placeholder="#team-hogql, #team-query-performance"
        value={text}
        onChange={(e) => setText(e.target.value)}
        onBlur={save}
        onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
      />
      <span className="hint">
        Pull requests linked in these channels join your inbox while they still need a review, with who asked and what
        they said. Not ones you posted, or ones asked of someone else by name. Productor reads the channels every 10
        minutes through Claude Code, with the Slack connector on your Claude account, and only ever reads.
      </span>
    </>
  );
}

/** The voice agents narrate videos and read aloud with. */
function VoicePicker() {
  const settings = useStore((s) => s.settings);
  const setSettings = useStore((s) => s.setSettings);
  const [voices, setVoices] = useState<string[]>([]);
  useEffect(() => {
    api.listVoices().then(setVoices, () => setVoices([]));
  }, []);
  const better = voices.some((v) => v.includes("(Premium)") || v.includes("(Enhanced)"));
  return (
    <section className="form">
      <h2>Narration</h2>
      <label htmlFor="voice">Voice for videos and read-aloud</label>
      <div className="row">
        <select
          id="voice"
          value={settings.voice}
          onChange={(e) => setSettings({ ...settings, voice: e.target.value })}
        >
          <option value="">Best installed</option>
          {voices.map((voice) => (
            <option key={voice} value={voice}>
              {voice}
            </option>
          ))}
        </select>
        <button
          className="button small"
          onClick={() => api.previewVoice(settings.voice).catch(useStore.getState().reportError)}
        >
          Listen
        </button>
      </div>
      <span className="hint">
        {better
          ? "Premium and Enhanced voices sound the most natural."
          : "These are macOS's basic voices. For a much more natural one, download a Premium voice such as Zoe or Ava in System Settings → Accessibility → Spoken Content → System voice → Manage Voices, then pick it here."}
      </span>
    </section>
  );
}
