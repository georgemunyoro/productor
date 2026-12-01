import { useEffect, useState } from "react";
import { api } from "../api";
import { useStore } from "../store";
import { AGENT_NAMES, type AgentKind, type Chat } from "../types";

/** Model names each agent's CLI accepts as shorthand; others can be typed. */
const MODELS: Record<AgentKind, { id: string; label: string }[]> = {
  claude: [
    { id: "fable", label: "Fable" },
    { id: "opus", label: "Opus" },
    { id: "sonnet", label: "Sonnet" },
    { id: "haiku", label: "Haiku" },
  ],
  codex: [],
  // Read from the user's account; see `useAntigravityModels`.
  antigravity: [],
};

/** Antigravity's models depend on the user's plan, so they are asked for once. */
let antigravityModels: Promise<{ id: string; label: string }[]> | null = null;

/** The models offered for an agent: Claude's shorthands, or Antigravity's from the account. */
export function useModels(agent: AgentKind) {
  const antigravity = useAntigravityModels(agent === "antigravity");
  return agent === "antigravity" ? antigravity : MODELS[agent];
}

function useAntigravityModels(wanted: boolean) {
  const [models, setModels] = useState<{ id: string; label: string }[]>([]);
  useEffect(() => {
    if (!wanted) return;
    antigravityModels ??= api.antigravityModels().catch(() => {
      antigravityModels = null;
      return [];
    });
    let live = true;
    void antigravityModels.then((list) => live && setModels(list));
    return () => {
      live = false;
    };
  }, [wanted]);
  return models;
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

  const antigravity = useAntigravityModels(chat.agent === "antigravity");
  const known = chat.agent === "antigravity" ? antigravity : MODELS[chat.agent];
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
          {known.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label}
            </option>
          ))}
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
