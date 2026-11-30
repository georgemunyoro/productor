// Turning an MCP server's settings into the fields of the form that edits
// them, and back.
import type { McpServer } from "./types";

/** How a server is reached: a program started here, or an address. */
export type McpKind = "stdio" | "http" | "sse" | "ws";

export interface McpForm {
  name: string;
  kind: McpKind;
  /** The program and its arguments, as they would be typed in a shell. */
  command: string;
  /** One `NAME=value` per line. */
  env: string;
  url: string;
  /** One `Name: value` per line. */
  headers: string;
}

export const EMPTY_FORM: McpForm = { name: "", kind: "stdio", command: "", env: "", url: "", headers: "" };

/** Splits a command line into words the way a shell would, quotes and all. */
export function splitCommand(text: string): string[] {
  const words: string[] = [];
  let word: string | null = null;
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      if (c === quote) quote = null;
      else if (c === "\\" && quote === '"' && (text[i + 1] === '"' || text[i + 1] === "\\")) word += text[++i];
      else word += c;
    } else if (c === '"' || c === "'") {
      quote = c;
      word ??= "";
    } else if (c === "\\" && i + 1 < text.length) {
      word = (word ?? "") + text[++i];
    } else if (/\s/.test(c)) {
      if (word !== null) words.push(word);
      word = null;
    } else {
      word = (word ?? "") + c;
    }
  }
  if (word !== null) words.push(word);
  return words;
}

/** Writes words as one command line that `splitCommand` reads back. */
export function joinCommand(words: string[]): string {
  return words.map((word) => (/^[\w@%+=:,./-]+$/.test(word) ? word : `'${word.replace(/'/g, `'\\''`)}'`)).join(" ");
}

/** Reads `NAME=value` or `Name: value` lines. `bad` is the first line that is neither. */
export function parsePairs(text: string, separator: "=" | ":"): { pairs: Record<string, string>; bad: string | null } {
  const pairs: Record<string, string> = {};
  for (const line of text.split("\n").map((l) => l.trim()).filter(Boolean)) {
    const at = line.indexOf(separator);
    if (at < 1) return { pairs, bad: line };
    pairs[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return { pairs, bad: null };
}

function strings(value: unknown): Record<string, string> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  return Object.fromEntries(Object.entries(value).filter(([, v]) => typeof v === "string")) as Record<string, string>;
}

function kindOf(config: Record<string, unknown>): McpKind {
  if (typeof config.command === "string") return "stdio";
  if (config.type === "sse" || config.type === "ws") return config.type;
  return "http";
}

/** What a server is reached by, for showing in a list. */
export function targetOf(config: Record<string, unknown>): string {
  if (typeof config.command !== "string") return typeof config.url === "string" ? config.url : "";
  const args = Array.isArray(config.args) ? config.args.filter((a): a is string => typeof a === "string") : [];
  return joinCommand([config.command, ...args]);
}

export function formOf(server: McpServer): McpForm {
  const { config } = server;
  const lines = (pairs: unknown, separator: string) =>
    Object.entries(strings(pairs)).map(([name, value]) => `${name}${separator}${value}`).join("\n");
  const kind = kindOf(config);
  return {
    name: server.name,
    kind,
    command: kind === "stdio" ? targetOf(config) : "",
    env: lines(config.env, "="),
    url: typeof config.url === "string" ? config.url : "",
    headers: lines(config.headers, ": "),
  };
}

/** Settings the form has no field for are kept when they still apply. */
const OWN_KEYS = ["type", "command", "args", "env", "url", "headers"];

/**
 * The settings a form describes, or what is wrong with it. `original` is the
 * server being changed, if any.
 */
export function configOf(form: McpForm, original?: McpServer): { config: Record<string, unknown> } | { error: string } {
  if (!/^[A-Za-z0-9_-]+$/.test(form.name.trim())) {
    return { error: "Give it a name made of letters, numbers, hyphens and underscores." };
  }
  const kept =
    original && kindOf(original.config) === form.kind
      ? Object.fromEntries(Object.entries(original.config).filter(([key]) => !OWN_KEYS.includes(key)))
      : {};
  if (form.kind === "stdio") {
    const [command, ...args] = splitCommand(form.command);
    if (!command) return { error: "Say which command starts the server." };
    const env = parsePairs(form.env, "=");
    if (env.bad) return { error: `“${env.bad}” is not a NAME=value line.` };
    return { config: { ...kept, type: "stdio", command, args, env: env.pairs } };
  }
  const url = form.url.trim();
  if (!/^(https?|wss?):\/\/\S+$/.test(url)) return { error: "Give the server's full address, starting with https://." };
  const headers = parsePairs(form.headers, ":");
  if (headers.bad) return { error: `“${headers.bad}” is not a Name: value line.` };
  const config: Record<string, unknown> = { ...kept, type: form.kind, url };
  if (Object.keys(headers.pairs).length > 0) config.headers = headers.pairs;
  return { config };
}

/**
 * Reads the JSON a server's instructions usually give: one server's
 * settings, or a `mcpServers` list holding it. Null if the text is not that.
 */
export function formFromJson(text: string): McpForm | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
  const isServer = (v: unknown): boolean => isObject(v) && (typeof v.command === "string" || typeof v.url === "string");
  if (!isObject(parsed)) return null;
  if (isServer(parsed)) return formOf({ name: "", config: parsed });
  const list = [parsed.mcpServers, parsed.servers, parsed].find(isObject);
  const found = Object.entries(list ?? {}).find(([, config]) => isServer(config));
  return found ? formOf({ name: found[0].replace(/[^A-Za-z0-9_-]+/g, "-"), config: found[1] as Record<string, unknown> }) : null;
}
