import { useEffect, useState } from "react";
import { api } from "../api";
import { useStore } from "../store";
import { AGENT_NAMES, type AgentKind, type Chat } from "../types";

type Model = { id: string; label: string; more?: boolean };

/** Claude Code's shorthands, offered until the account's own list arrives
 * or if it cannot be had; other names can be typed. */
const CLAUDE_SHORTHANDS: Model[] = [
  { id: "fable", label: "Fable" },
  { id: "opus", label: "Opus" },
  { id: "sonnet", label: "Sonnet" },
  { id: "haiku", label: "Haiku" },
];

/** Claude's and Antigravity's models depend on the account, so each is
 * asked for once, and again after the account changes. */
const asked: Partial<Record<AgentKind, Promise<Model[]>>> = {};

/** Forgets Claude's models, after the account it runs on has changed. */
export function forgetClaudeModels() {
  delete asked.claude;
  window.dispatchEvent(new Event(CLAUDE_MODELS_CHANGED));
}
const CLAUDE_MODELS_CHANGED = "productor:claude-models";

const FETCH: Partial<Record<AgentKind, () => Promise<Model[]>>> = {
  claude: api.claudeModels,
  antigravity: api.antigravityModels,
};

/** The models offered for an agent, read from its account where it can say. */
export function useModels(agent: AgentKind): Model[] {
  const fallback = agent === "claude" ? CLAUDE_SHORTHANDS : [];
  const [models, setModels] = useState<{ agent: AgentKind; list: Model[] } | null>(null);
  const [asking, setAsking] = useState(0);
  useEffect(() => {
    const again = () => setAsking((n) => n + 1);
    window.addEventListener(CLAUDE_MODELS_CHANGED, again);
    return () => window.removeEventListener(CLAUDE_MODELS_CHANGED, again);
  }, []);
  useEffect(() => {
    const fetch = FETCH[agent];
    if (!fetch) return;
    const promise = (asked[agent] ??= fetch().catch(() => {
      delete asked[agent];
      return [];
    }));
    let live = true;
    void promise.then((list) => live && setModels({ agent, list }));
    return () => {
      live = false;
    };
  }, [agent, asking]);
  const list = models?.agent === agent ? models.list : [];
  return list.length > 0 ? list : fallback;
}

/** The options for a list of models, with the ones Claude Code tucks away
 * as older or less used in a group of their own. */
export function ModelOptions({ models }: { models: Model[] }) {
  const more = models.filter((m) => m.more);
  const option = (m: Model) => (
    <option key={m.id} value={m.id}>
      {m.label}
    </option>
  );
  return (
    <>
      {models.filter((m) => !m.more).map(option)}
      {more.length > 0 && <optgroup label="More models">{more.map(option)}</optgroup>}
    </>
  );
}

const CUSTOM = "__custom__";

/**
 * Chooses the agent, its model and whether it runs in fast mode. The agent
 * is fixed once the conversation starts; model and speed can change between
 * turns.
 */
export function ModelPicker(props: { chat: Chat; busy: boolean; onPickAgent?: (agent: AgentKind) => void }) {
  const { chat, busy, onPickAgent } = props;
  const defaults = useStore((s) => s.agentDefaults);
  // Set once Claude Code has turned fast mode down, with its reason.
  const refused = useStore((s) => (chat.agent === "claude" ? s.claudeFastRefused : null));
  const { setChatOptions } = useStore.getState();
  const [typing, setTyping] = useState(false);
  const [custom, setCustom] = useState("");

  const known = useModels(chat.agent);
  const defaultModel =
    chat.agent === "claude" ? defaults.claudeModel : chat.agent === "codex" ? defaults.codexModel : null;
  // With nothing chosen, the agent's own configuration decides the speed.
  const fast = chat.fast ?? (chat.agent === "codex" ? defaults.codexFast : false);
  const isCustom = chat.model !== null && !known.some((m) => m.id === chat.model);

  const saveCustom = () => {
    const model = custom.trim();
    setTyping(false);
    if (model) void setChatOptions(chat, model, chat.fast);
  };

  return (
    <span className="model-picker">
      {onPickAgent ? (
        <select
          className="agent-picker"
          aria-label="Agent"
          value={chat.agent}
          disabled={busy}
          onChange={(e) => onPickAgent(e.target.value as AgentKind)}
        >
          <option value="claude">Claude</option>
          <option value="codex">Codex</option>
          <option value="antigravity">Antigravity</option>
        </select>
      ) : (
        <span className="agent-label">{AGENT_NAMES[chat.agent]}</span>
      )}
      {typing ? (
        <input
          className="agent-picker model-input"
          aria-label="Model name"
          autoFocus
          spellCheck={false}
          placeholder="Model name"
          value={custom}
          onChange={(e) => setCustom(e.target.value)}
          onBlur={saveCustom}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
            if (e.key === "Escape") setTyping(false);
          }}
        />
      ) : (
        <select
          className="agent-picker"
          aria-label="Model"
          value={chat.model ?? ""}
          disabled={busy}
          title={busy ? "The model can be changed when the agent has finished its turn" : undefined}
          onChange={(e) => {
            if (e.target.value === CUSTOM) {
              setCustom(isCustom ? (chat.model ?? "") : "");
              setTyping(true);
            } else void setChatOptions(chat, e.target.value || null, chat.fast);
          }}
        >
          <option value="">{defaultModel ? `Default (${defaultModel})` : "Default model"}</option>
          <ModelOptions models={known} />
          {isCustom && <option value={chat.model!}>{chat.model}</option>}
          <option value={CUSTOM}>Other…</option>
        </select>
      )}
      {chat.agent !== "antigravity" && (
      <label
        className="fast-toggle"
        title={
          refused
            ? `Fast mode is not available: ${refused}.`
            : chat.agent === "claude"
              ? "Fast mode: faster output from Claude Opus, billed as extra usage."
              : "Fast mode: Codex's fast service tier."
        }
      >
        <input
          type="checkbox"
          checked={fast && !refused}
          disabled={busy || Boolean(refused)}
          onChange={(e) => setChatOptions(chat, chat.model, e.target.checked)}
        />
        Fast
      </label>
      )}
    </span>
  );
}
