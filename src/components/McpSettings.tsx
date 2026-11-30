import { confirm } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api } from "../api";
import { configOf, EMPTY_FORM, formFromJson, formOf, targetOf, type McpForm, type McpKind } from "../mcp";
import type { McpServer, McpStatus } from "../types";

const STATE_CHIPS: Record<McpStatus["state"], [string, string]> = {
  connected: ["done", "Connected"],
  needs_auth: ["needs_approval", "Needs sign-in"],
  failed: ["failed", "Not connecting"],
  off: ["", "Off"],
};

function StateChip({ status, checking }: { status?: McpStatus; checking: boolean }) {
  if (!status) return checking ? <span className="chip">Checking…</span> : null;
  const [tone, label] = STATE_CHIPS[status.state];
  return <span className={`chip ${tone}`}>{status.state === "off" && status.detail ? status.detail : label}</span>;
}

/** The fields for adding a server or changing one. */
function ServerForm(props: { original?: McpServer; onSaved: () => void; onCancel: () => void }) {
  const { original } = props;
  const [form, setForm] = useState<McpForm>(original ? formOf(original) : EMPTY_FORM);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const set = (change: Partial<McpForm>) => setForm((f) => ({ ...f, ...change }));
  const local = form.kind === "stdio";

  const save = async () => {
    const built = configOf(form, original);
    if ("error" in built) return setError(built.error);
    setSaving(true);
    setError(null);
    try {
      await api.mcpSave(form.name.trim(), built.config, original?.name ?? null);
      props.onSaved();
    } catch (e) {
      setError(String(e));
      setSaving(false);
    }
  };

  return (
    <fieldset
      className="mcp-form"
      // Instructions for a server usually give its settings as JSON; pasting
      // that anywhere here fills the fields in.
      onPaste={(e) => {
        const pasted = formFromJson(e.clipboardData.getData("text"));
        if (!pasted) return;
        e.preventDefault();
        setForm({ ...pasted, name: pasted.name || form.name });
        setError(null);
      }}
    >
      <legend>{original ? original.name : "New server"}</legend>
      <div className="row">
        <label className="grow">
          Name
          <input
            autoFocus={!original}
            className="mono"
            spellCheck={false}
            value={form.name}
            placeholder="sentry"
            onChange={(e) => set({ name: e.target.value })}
          />
        </label>
        <label>
          It is
          <select value={form.kind} onChange={(e) => set({ kind: e.target.value as McpKind })}>
            <option value="stdio">a command run on this Mac</option>
            <option value="http">at an address (HTTP)</option>
            <option value="sse">at an address (SSE)</option>
            {form.kind === "ws" && <option value="ws">at an address (WebSocket)</option>}
          </select>
        </label>
      </div>
      {local ? (
        <>
          <label>
            Command
            <input
              className="mono"
              spellCheck={false}
              value={form.command}
              placeholder="npx -y @modelcontextprotocol/server-filesystem /Users/you/notes"
              onChange={(e) => set({ command: e.target.value })}
              onKeyDown={(e) => e.key === "Enter" && void save()}
            />
          </label>
          <label>
            Environment variables
            <textarea
              className="mono"
              spellCheck={false}
              rows={2}
              value={form.env}
              placeholder="API_KEY=…"
              onChange={(e) => set({ env: e.target.value })}
            />
            <span className="hint">One NAME=value per line. Leave empty if the server needs none.</span>
          </label>
        </>
      ) : (
        <>
          <label>
            Address
            <input
              className="mono"
              spellCheck={false}
              value={form.url}
              placeholder="https://mcp.sentry.dev/mcp"
              onChange={(e) => set({ url: e.target.value })}
              onKeyDown={(e) => e.key === "Enter" && void save()}
            />
          </label>
          <label>
            Headers
            <textarea
              className="mono"
              spellCheck={false}
              rows={2}
              value={form.headers}
              placeholder="Authorization: Bearer …"
              onChange={(e) => set({ headers: e.target.value })}
            />
            <span className="hint">
              One Name: value per line. Leave empty for a server you sign in to in the browser; it will show a Sign in
              button once added.
            </span>
          </label>
        </>
      )}
      {error && <p className="panel-error left">{error}</p>}
      <div className="form-actions">
        {!original && <span className="hint">Have the server's JSON settings? Paste them here to fill this in.</span>}
        <span className="spacer" />
        <button className="button small" disabled={saving} onClick={props.onCancel}>
          Cancel
        </button>
        <button className="button small primary" disabled={saving} onClick={() => void save()}>
          {saving ? "Saving…" : original ? "Save" : "Add"}
        </button>
      </div>
    </fieldset>
  );
}

/** The MCP servers Claude agents can use: the user's own, which can be changed here, and the rest. */
export function McpSettings() {
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [statuses, setStatuses] = useState<McpStatus[] | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** The name of the server being changed, or "" while adding one. */
  const [editing, setEditing] = useState<string | null>(null);
  const [signingIn, setSigningIn] = useState<string | null>(null);

  const load = () => api.mcpServers().then(setServers, () => setServers([]));
  const check = () => {
    setChecking(true);
    setError(null);
    api
      .mcpCheck()
      .then(setStatuses, (e) => setError(String(e)))
      .finally(() => setChecking(false));
  };
  useEffect(() => void load(), []);

  const changed = () => {
    setEditing(null);
    setStatuses(null);
    void load().then(check);
  };
  const remove = async (name: string) => {
    const ok = await confirm(`Claude agents will no longer have ${name}, here or in a terminal.`, {
      title: `Remove ${name}?`,
      okLabel: "Remove",
    });
    if (!ok) return;
    setError(null);
    await api.mcpRemove(name).catch((e) => setError(String(e)));
    setStatuses((all) => all?.filter((s) => s.name !== name) ?? null);
    void load();
  };
  const signIn = (name: string) => {
    setSigningIn(name);
    setError(null);
    api
      .mcpLogin(name)
      .then(check, (e) => setError(`Signing in to ${name}: ${e}`))
      .finally(() => setSigningIn(null));
  };
  const signInButton = (status?: McpStatus) =>
    status?.state === "needs_auth" && (
      <button className="button small" disabled={signingIn !== null} onClick={() => signIn(status.name)}>
        {signingIn === status.name ? "Finish in your browser…" : "Sign in"}
      </button>
    );

  const statusOf = (name: string) => statuses?.find((s) => s.name === name);
  const own = new Set(servers?.map((s) => s.name));
  const others = statuses?.filter((s) => !own.has(s.name)) ?? [];
  const working = others.filter((s) => s.state === "connected").length;

  return (
    <section className="form">
      <h2>MCP servers</h2>
      <span className="hint">
        Extra tools for your Claude agents: issue trackers, dashboards, databases and the like. These are Claude Code's
        own servers, so one added here also works in a terminal, and the other way round. Chats pick up a change on
        their next message; one that is working at the time keeps what it started with until it next sits idle.
      </span>
      {servers?.length === 0 && editing === null && <span className="hint">You have not added any yet.</span>}
      {servers && servers.length > 0 && (
        <ul className="member-list">
          {servers.map((server) => {
            const status = statusOf(server.name);
            return editing === server.name ? (
              <li key={server.name}>
                <ServerForm original={server} onSaved={changed} onCancel={() => setEditing(null)} />
              </li>
            ) : (
              <li key={server.name} className="automation">
                <span className="automation-text">
                  <span className="member-name">{server.name}</span>
                  <span className="member-detail mono">{targetOf(server.config)}</span>
                  {status?.state === "failed" && status.detail && <span className="health-fix">{status.detail}</span>}
                </span>
                <StateChip status={status} checking={checking} />
                {signInButton(status)}
                <button className="button small" disabled={editing !== null} onClick={() => setEditing(server.name)}>
                  Edit
                </button>
                <button className="button small" disabled={editing !== null} onClick={() => void remove(server.name)}>
                  Remove
                </button>
              </li>
            );
          })}
        </ul>
      )}
      {editing === "" && <ServerForm onSaved={changed} onCancel={() => setEditing(null)} />}
      {error && <p className="panel-error left">{error}</p>}
      <div className="form-actions">
        <button className="button small" disabled={editing !== null} onClick={() => setEditing("")}>
          Add a server
        </button>
        <button className="button small" disabled={checking} onClick={check}>
          {checking ? "Checking…" : statuses ? "Check again" : "Check connections"}
        </button>
        {checking && <span className="hint">Connecting to each server; this takes a little while.</span>}
      </div>
      {others.length > 0 && (
        <details className="mcp-others">
          <summary>
            {others.length} more from claude.ai and plugins, {working} connected
          </summary>
          <span className="hint">
            Connectors are added and removed in claude.ai's settings, and plugin servers with the plugin; signing in
            works from here.
          </span>
          <ul className="member-list">
            {others.map((status) => (
              <li key={status.name} className="automation">
                <span className="automation-text">
                  <span className="member-name">{status.name}</span>
                  <span className="member-detail mono">{status.target}</span>
                  {status.state === "failed" && status.detail && <span className="health-fix">{status.detail}</span>}
                </span>
                <StateChip status={status} checking={false} />
                {signInButton(status)}
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}
