//! Lets agents search and read the user's other chats, so they can pick up
//! context from earlier work without it being pasted in or forked whole.
//!
//! The app's own binary serves this as an MCP server over stdio when run as
//! `productor mcp <data dir> [chat id]`; every agent is started with it. It
//! only reads what the app has saved, and hands back what was said in each
//! turn (the user's message and the agent's reply) without tool calls or
//! their output, which is most of a long chat's size.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::store::{Chat, Data};

/// What every agent is told about the tools.
pub const PROMPT: &str = "The user works across many Productor chats. When they refer to earlier work \
(\"the bug we fixed last week\", \"what we decided about X\", \"pick up where that chat left off\"), or context \
from another chat would help, use the productor tools: search_chats to find it, list_chats to see what was \
active when, and read_chat to read just the turns you need. Prefer this to asking them to paste it.";

/// One message the user sent and how the agent answered it.
pub struct Turn {
    /// Counting from 1 within the chat.
    pub n: usize,
    pub at: u64,
    pub asked: String,
    /// The agent's last words in the turn.
    pub reply: String,
    /// Everything the agent wrote in the turn, its reply included.
    pub said: String,
}

/// A chat's turns, oldest first. Subagents' words are left out.
pub fn turns(events: &[Value]) -> Vec<Turn> {
    let starts: Vec<usize> = events.iter().enumerate().filter(|(_, e)| e["type"] == "productor_user").map(|(i, _)| i).collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let end = starts.get(n + 1).copied().unwrap_or(events.len());
            let texts: Vec<&str> = events[start..end]
                .iter()
                .filter(|e| e["type"] == "assistant" && e["parent_tool_use_id"].is_null())
                .flat_map(|e| e["message"]["content"].as_array().into_iter().flatten())
                .filter_map(|block| block["text"].as_str().filter(|t| !t.trim().is_empty()))
                .collect();
            Turn {
                n: n + 1,
                at: events[start]["ts"].as_u64().unwrap_or(0),
                asked: events[start]["text"].as_str().unwrap_or("").to_string(),
                reply: texts.last().map_or(String::new(), |t| t.to_string()),
                said: texts.join("\n\n"),
            }
        })
        .collect()
}

/// How an agent in `chat_id` starts the server: this same binary, pointed at
/// the app's data.
pub fn server_command<R: tauri::Runtime>(app: &tauri::AppHandle<R>, chat_id: &str) -> Option<(String, Vec<String>)> {
    use tauri::Manager;
    let exe = std::env::current_exe().ok()?;
    let dir = app.path().app_data_dir().ok()?;
    Some((exe.to_string_lossy().into(), vec!["mcp".into(), dir.to_string_lossy().into(), chat_id.into()]))
}

/// The server as Claude Code's `--mcp-config` takes it.
pub fn claude_config<R: tauri::Runtime>(app: &tauri::AppHandle<R>, chat_id: &str) -> Option<String> {
    let (command, args) = server_command(app, chat_id)?;
    Some(json!({ "mcpServers": { "productor": { "type": "stdio", "command": command, "args": args } } }).to_string())
}

/// The server as Codex's `-c` overrides take it. JSON strings and arrays of
/// strings are also valid TOML.
pub fn codex_config<R: tauri::Runtime>(app: &tauri::AppHandle<R>, chat_id: &str) -> Vec<String> {
    let Some((command, args)) = server_command(app, chat_id) else { return Vec::new() };
    vec![
        "-c".into(),
        format!("mcp_servers.productor.command={}", json!(command)),
        "-c".into(),
        format!("mcp_servers.productor.args={}", json!(args)),
    ]
}

/// Serves the tools on stdin and stdout until stdin closes.
pub fn serve(dir: PathBuf, own_chat: Option<String>) {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        // Notifications get no answer.
        let Some(id) = request.get("id").cloned() else { continue };
        let params = &request["params"];
        let outcome = match request["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "productor", "version": env!("CARGO_PKG_VERSION") },
                "instructions": PROMPT,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let library = Library::load(&dir, own_chat.as_deref());
                let (text, failed) = match call(&library, params["name"].as_str().unwrap_or(""), &params["arguments"]) {
                    Ok(text) => (text, false),
                    Err(e) => (e, true),
                };
                Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
            }
            other => Err(format!("unknown method: {other}")),
        };
        let response = match outcome {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(message) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": message } }),
        };
        if writeln!(stdout, "{response}").and_then(|_| stdout.flush()).is_err() {
            break;
        }
    }
}

fn tools() -> Value {
    let since = json!({
        "type": "string",
        "description": "Only activity from this moment on: a date (2026-11-06) or a local date and time (2026-11-06T09:30).",
    });
    json!([
        {
            "name": "search_chats",
            "description": "Search the user's other Productor chats (workspaces, quick chats and reviews) for messages \
                containing all the given words. Returns the matching turns, newest first, each with its chat id and turn \
                number for read_chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words that must all appear in the turn, in the user's message or the agent's words." },
                    "since": since,
                    "limit": { "type": "integer", "description": "At most this many turns (default 15)." },
                },
                "required": ["query"],
            },
        },
        {
            "name": "list_chats",
            "description": "List the user's Productor chats, most recently active first, with where each ran and how many \
                messages it has.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": since,
                    "title": { "type": "string", "description": "Only chats whose title or workspace contains this." },
                    "limit": { "type": "integer", "description": "At most this many chats (default 30)." },
                },
            },
        },
        {
            "name": "read_chat",
            "description": "Read turns of one chat: each message the user sent and the agent's reply, without tool calls. \
                With no range, the last 10 turns.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string", "description": "The chat's id, or its first characters." },
                    "from_turn": { "type": "integer" },
                    "to_turn": { "type": "integer" },
                    "since": since,
                    "everything": { "type": "boolean", "description": "Include all the agent wrote in each turn, not just its final reply." },
                },
                "required": ["chat_id"],
            },
        },
    ])
}

/// The chats as saved, read fresh for each call.
struct Library {
    data: Data,
    dir: PathBuf,
    own_chat: Option<String>,
}

impl Library {
    fn load(dir: &Path, own_chat: Option<&str>) -> Self {
        // The app replaces the file in one step when saving, so it is never
        // seen half-written.
        let data = std::fs::read_to_string(dir.join("state.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Library { data, dir: dir.to_path_buf(), own_chat: own_chat.map(String::from) }
    }

    /// Every chat but this one.
    fn chats(&self) -> impl Iterator<Item = &Chat> {
        self.data.chats.iter().filter(|c| Some(&c.id) != self.own_chat.as_ref() && c.turns > 0)
    }

    fn turns(&self, chat: &Chat) -> Vec<Turn> {
        let events: Vec<Value> = std::fs::read_to_string(self.dir.join("chats").join(format!("{}.jsonl", chat.id)))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        turns(&events)
    }

    fn heading(&self, chat: &Chat) -> String {
        let title = chat.title.as_deref().unwrap_or("Untitled chat");
        format!("{}: {title}", place_of(&self.data, chat))
    }
}

/// Where a chat happened, in words: a workspace's name, or a quick chat and
/// its repository.
fn place_of(data: &crate::store::Data, chat: &Chat) -> String {
    if chat.inbox_id.is_some() {
        return "Review".into();
    }
    match chat.workspace_id.as_deref().and_then(|id| data.workspaces.iter().find(|w| w.id == id)) {
        Some(ws) => ws.name.clone(),
        None => chat
            .repo_id
            .as_deref()
            .and_then(|id| data.repos.iter().find(|r| r.id == id))
            .map_or("Quick chat".into(), |r| format!("Quick chat in {}", r.name)),
    }
}

fn call(library: &Library, tool: &str, args: &Value) -> Result<String, String> {
    let since = match args["since"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(text) => parse_since(text).ok_or_else(|| format!("Could not read the time \"{text}\"; use 2026-11-06 or 2026-11-06T09:30."))?,
        None => 0,
    };
    let limit = |default: u64| args["limit"].as_u64().unwrap_or(default).clamp(1, 100) as usize;
    match tool {
        "search_chats" => Ok(search(library, args["query"].as_str().unwrap_or(""), since, limit(15))),
        "list_chats" => Ok(list(library, args["title"].as_str().unwrap_or(""), since, limit(30))),
        "read_chat" => read(library, args, since),
        other => Err(format!("unknown tool: {other}")),
    }
}

fn parse_since(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.timestamp_millis() as u64);
    }
    let local = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)))?;
    Local.from_local_datetime(&local).earliest().map(|t| t.timestamp_millis() as u64)
}

fn when(at: u64) -> String {
    Local.timestamp_millis_opt(at as i64).single().map_or_else(String::new, |t| t.format("%a %d %b %Y %H:%M").to_string())
}

/// The text around the first of `terms` found in it, on one line.
fn snippet(text: &str, terms: &[String], width: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    let lower: Vec<char> = flat.to_lowercase().chars().collect();
    // Lowercasing can change a string's length; fall back to the start then.
    let hit = if lower.len() == chars.len() {
        let lower: String = lower.iter().collect();
        terms.iter().filter_map(|t| lower.find(t.as_str())).min().map(|byte| lower[..byte].chars().count())
    } else {
        None
    };
    let start = hit.map_or(0, |at| at.saturating_sub(width / 3));
    let end = (start + width).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out = format!("…{out}");
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

fn search(library: &Library, query: &str, since: u64, limit: usize) -> String {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return "Give some words to search for.".into();
    }
    let mut hits: Vec<(u64, String)> = Vec::new();
    for chat in library.chats() {
        let heading = library.heading(chat);
        for turn in library.turns(chat).into_iter().filter(|t| t.at >= since) {
            let haystack = format!("{}\n{}", turn.asked.to_lowercase(), turn.said.to_lowercase());
            if !terms.iter().all(|t| haystack.contains(t.as_str())) {
                continue;
            }
            let said = if terms.iter().any(|t| turn.said.to_lowercase().contains(t.as_str())) { &turn.said } else { &turn.reply };
            hits.push((
                turn.at,
                format!(
                    "- chat {} turn {} · {} · {heading}\n  User: {}\n  Agent: {}",
                    chat.id,
                    turn.n,
                    when(turn.at),
                    snippet(&turn.asked, &terms, 240),
                    snippet(said, &terms, 320),
                ),
            ));
        }
    }
    if hits.is_empty() {
        return format!("No chats mention all of: {query}.");
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    let total = hits.len();
    let shown: Vec<String> = hits.into_iter().take(limit).map(|(_, line)| line).collect();
    let more = if total > shown.len() { format!("\n\n{} more matches; narrow the search or raise the limit.", total - shown.len()) } else { String::new() };
    format!("{}{more}", shown.join("\n"))
}

fn list(library: &Library, title: &str, since: u64, limit: usize) -> String {
    let filter = title.to_lowercase();
    let mut rows: Vec<(u64, String)> = library
        .chats()
        .filter_map(|chat| {
            let heading = library.heading(chat);
            if !heading.to_lowercase().contains(&filter) {
                return None;
            }
            let turns = library.turns(chat);
            let last = turns.last()?.at;
            if last < since {
                return None;
            }
            let recent = turns.iter().filter(|t| t.at >= since).count();
            let count = if since > 0 { format!("{recent} of {} messages since then", turns.len()) } else { format!("{} messages", turns.len()) };
            Some((last, format!("- {} · {heading} · {count} · last active {}", chat.id, when(last))))
        })
        .collect();
    if rows.is_empty() {
        return "No chats match.".into();
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter().take(limit).map(|(_, row)| row).collect::<Vec<_>>().join("\n")
}

/// Stops a reply before it swamps the reader's context.
const READ_BUDGET: usize = 40_000;

fn read(library: &Library, args: &Value, since: u64) -> Result<String, String> {
    let wanted = args["chat_id"].as_str().unwrap_or("").trim();
    if wanted.is_empty() {
        return Err("Say which chat to read.".into());
    }
    let matching: Vec<&Chat> = library.data.chats.iter().filter(|c| c.id.starts_with(wanted)).collect();
    let chat = match matching.as_slice() {
        [chat] => *chat,
        [] => return Err(format!("No chat has the id {wanted}.")),
        _ => return Err(format!("{} chats start with {wanted}; give more of the id.", matching.len())),
    };
    let turns = library.turns(chat);
    let everything = args["everything"].as_bool().unwrap_or(false);
    let from = args["from_turn"].as_u64().map(|n| n as usize);
    let to = args["to_turn"].as_u64().map(|n| n as usize);
    let chosen: Vec<&Turn> = if from.is_none() && to.is_none() && since == 0 {
        turns.iter().rev().take(10).rev().collect()
    } else {
        turns
            .iter()
            .filter(|t| t.at >= since && from.is_none_or(|f| t.n >= f) && to.is_none_or(|l| t.n <= l))
            .collect()
    };
    let mut out = format!("{} · {} messages in all\n", library.heading(chat), turns.len());
    let mut shown = 0;
    for turn in &chosen {
        let agent = if everything { &turn.said } else { &turn.reply };
        let part = format!(
            "\n## Turn {} · {}\n\nUser: {}\n\nAgent: {}\n",
            turn.n,
            when(turn.at),
            cut(&turn.asked, 4000),
            cut(agent, if everything { 12_000 } else { 6000 }),
        );
        if shown > 0 && out.len() + part.len() > READ_BUDGET {
            out += &format!("\nStopped before turn {} to keep this short; read on with from_turn {}.\n", turn.n, turn.n);
            break;
        }
        out += &part;
        shown += 1;
    }
    if chosen.is_empty() {
        out += "\nNo turns in that range.\n";
    }
    Ok(out)
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}… [cut; {} characters in all]", text.chars().take(max).collect::<String>(), text.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Value {
        json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "text", "text": text }] } })
    }

    fn library(dir: &Path) -> Library {
        let chats = [("a", "Fix the login loop"), ("b", "Billing export"), ("me", "This chat")];
        let state = json!({ "chats": chats.iter().map(|(id, title)| json!({ "id": id, "title": title, "turns": 2, "createdAt": 0 })).collect::<Vec<_>>() });
        std::fs::create_dir_all(dir.join("chats")).unwrap();
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let log = |events: Vec<Value>| events.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let day: u64 = 86_400_000;
        std::fs::write(
            dir.join("chats/a.jsonl"),
            log(vec![
                json!({ "type": "productor_user", "text": "Users loop on login after the redirect", "ts": 10 * day }),
                json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "name": "Grep" }] } }),
                reply("The `next` parameter pointed back at the login page."),
                json!({ "type": "assistant", "parent_tool_use_id": "t", "message": { "content": [{ "type": "text", "text": "subagent chatter about redirect" }] } }),
                reply("Fixed: we now ignore a next URL that is itself a login URL."),
                json!({ "type": "productor_user", "text": "Open a PR", "ts": 20 * day }),
                reply("Opened #12."),
            ]),
        )
        .unwrap();
        std::fs::write(dir.join("chats/b.jsonl"), log(vec![json!({ "type": "productor_user", "text": "Export billing as CSV", "ts": 15 * day }), reply("Done.")])).unwrap();
        std::fs::write(dir.join("chats/me.jsonl"), log(vec![json!({ "type": "productor_user", "text": "login redirect again?", "ts": 30 * day })])).unwrap();
        Library::load(dir, Some("me"))
    }

    #[test]
    fn turns_pair_each_message_with_the_agents_last_words() {
        let events = vec![json!({ "type": "productor_user", "text": "Hi", "ts": 5 }), reply("One"), reply("Two"), json!({ "type": "productor_user", "text": "Again", "ts": 9 })];
        let turns = turns(&events);
        assert_eq!((turns[0].n, turns[0].at, turns[0].reply.as_str(), turns[0].said.as_str()), (1, 5, "Two", "One\n\nTwo"));
        assert_eq!((turns[1].n, turns[1].reply.as_str()), (2, ""));
    }

    #[test]
    fn agents_can_find_and_read_other_chats() {
        let dir = std::env::temp_dir().join(format!("productor-history-{}", uuid::Uuid::new_v4()));
        let library = library(&dir);

        let found = call(&library, "search_chats", &json!({ "query": "Login REDIRECT" })).unwrap();
        assert!(found.contains("chat a turn 1") && found.contains("Users loop on login"), "{found}");
        assert!(!found.contains("chat me"), "the asking chat is left out");
        assert!(!found.contains("subagent chatter"));
        let later = call(&library, "search_chats", &json!({ "query": "login", "since": "1970-01-18" })).unwrap();
        assert!(later.starts_with("No chats mention"), "{later}");

        let listed = call(&library, "list_chats", &json!({})).unwrap();
        assert!(listed.find("Fix the login loop").unwrap() < listed.find("Billing export").unwrap(), "most recent first: {listed}");

        let read = call(&library, "read_chat", &json!({ "chat_id": "a", "from_turn": 1, "to_turn": 1 })).unwrap();
        assert!(read.contains("## Turn 1") && !read.contains("## Turn 2"));
        assert!(read.contains("Agent: Fixed: we now ignore") && !read.contains("pointed back"), "only the final reply: {read}");
        let everything = call(&library, "read_chat", &json!({ "chat_id": "a", "everything": true })).unwrap();
        assert!(everything.contains("pointed back") && everything.contains("Opened #12."));
        assert!(call(&library, "read_chat", &json!({ "chat_id": "zzz" })).is_err());
        assert!(call(&library, "search_chats", &json!({ "query": "x", "since": "last tuesday" })).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn snippets_centre_on_the_match() {
        let text = format!("{} needle {}", "a ".repeat(200), "b ".repeat(200));
        let s = snippet(&text, &["needle".into()], 60);
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"));
    }
}
