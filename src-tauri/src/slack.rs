//! Review requests posted in Slack. Teams often ask for reviews in a channel
//! rather than on GitHub ("need a hogql stamp on this one"), and those asks
//! never reach GitHub's list of review requests. The user names the channels
//! to watch, and every pull request linked there that still needs a review
//! joins the inbox, with who asked and what they said.
//!
//! Slack is read through Claude Code, with the Slack connector the user has
//! already connected to their Claude account, so there is nothing to set up.
//! A small model makes the read-only tool calls and Productor reads their
//! results itself: which links count is decided here, not by the model. All
//! of Claude Code's other tools are switched off for these runs, which keeps
//! each one to a fraction of a cent.

use crate::store::{InboxItem, SlackAsk, SlackChannel};
use crate::{now_ms, AppState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::io::{AsyncBufReadExt, BufReader};

const POLL_EVERY: Duration = Duration::from_secs(10 * 60);
/// How far back the first read of a channel goes, and how long an ask is
/// remembered.
const LOOK_BACK_SECS: u64 = 14 * 24 * 60 * 60;
const MODEL: &str = "haiku";

/// The only tools Claude Code is left with: all of them only read.
const READ_CHANNEL: &str = "mcp__claude_ai_Slack__slack_read_channel";
const FIND_CHANNEL: &str = "mcp__claude_ai_Slack__slack_search_channels";
const WHO_AM_I: &str = "mcp__claude_ai_Slack__slack_read_user_profile";
const TOOLS: [&str; 3] = [READ_CHANNEL, FIND_CHANNEL, WHO_AM_I];

/// One tool call Claude Code made, with what it got back.
struct Call {
    tool: String,
    input: Value,
    output: String,
}

enum Run {
    Done(Vec<Call>),
    /// Claude Code offered tools beyond the Slack ones; run again with these
    /// switched off too.
    MoreTools(Vec<String>),
}

/// Has Claude Code make the tool calls `prompt` asks for, and returns them.
async fn run(prompt: &str, other_tools: &[String], use_api_key: bool) -> Result<Run, String> {
    let mut cmd = tokio::process::Command::new("claude");
    cmd.args(["-p", "--model", MODEL, "--no-session-persistence", "--tools", "", "--disable-slash-commands"])
        .args(["--system-prompt", "You fetch Slack messages with the tools you are given and do nothing else."])
        .args(["--allowedTools", &TOOLS.join(",")])
        .args(["--output-format", "stream-json", "--verbose"])
        .current_dir(std::env::temp_dir())
        // Wait for connectors before starting, or Slack is not there yet.
        .env("MCP_CONNECTION_NONBLOCKING", "false")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::account::apply(&mut cmd);
    if !other_tools.is_empty() {
        cmd.args(["--disallowedTools", &other_tools.join(",")]);
    }
    if !use_api_key {
        cmd.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not run Claude Code: {e}"))?;
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child.stdin.take().ok_or("Could not talk to Claude Code.")?;
        stdin.write_all(prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let mut lines = BufReader::new(child.stdout.take().ok_or("Could not read Claude Code.")?).lines();
    let read = async {
        let mut asked: HashMap<String, (String, Value)> = HashMap::new();
        let mut calls = Vec::new();
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
            match event["type"].as_str() {
                Some("system") if event["subtype"] == "init" => {
                    let slack = event["mcp_servers"].as_array().into_iter().flatten().find(|s| s["name"] == "claude.ai Slack");
                    match slack.and_then(|s| s["status"].as_str()) {
                        Some("connected") => {}
                        Some("needs-auth") => {
                            return Err("Claude Code's Slack connector needs signing in again: open claude.ai, Settings, Connectors, Slack.".into())
                        }
                        Some(other) => return Err(format!("Claude Code's Slack connector is {other}.")),
                        None => {
                            return Err("Claude Code has no Slack connector. Connect Slack to your Claude account (claude.ai, Settings, Connectors), then check again.".into())
                        }
                    }
                    let extra = more_tools(&event, other_tools);
                    if !extra.is_empty() {
                        return Ok(Run::MoreTools(extra));
                    }
                }
                Some("assistant") => {
                    for part in event["message"]["content"].as_array().into_iter().flatten() {
                        if part["type"] == "tool_use" {
                            let id = part["id"].as_str().unwrap_or("").to_string();
                            asked.insert(id, (part["name"].as_str().unwrap_or("").to_string(), part["input"].clone()));
                        }
                    }
                }
                Some("user") => {
                    for part in event["message"]["content"].as_array().into_iter().flatten() {
                        if part["type"] != "tool_result" {
                            continue;
                        }
                        let Some((tool, input)) = asked.remove(part["tool_use_id"].as_str().unwrap_or("")) else { continue };
                        let output = match &part["content"] {
                            Value::String(text) => text.clone(),
                            parts => parts.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        };
                        calls.push(Call { tool, input, output });
                    }
                }
                Some("result") => {
                    if event["is_error"] == true && calls.is_empty() {
                        return Err(format!("Claude Code: {}", event["result"].as_str().unwrap_or("could not read Slack")));
                    }
                    return Ok(Run::Done(calls));
                }
                _ => {}
            }
        }
        Ok(Run::Done(calls))
    };
    let outcome = tokio::time::timeout(Duration::from_secs(180), read).await.map_err(|_| "Reading Slack took too long.".to_string())?;
    let _ = child.kill().await;
    outcome
}

/// The tools Claude Code started with that are neither the Slack ones
/// Productor uses nor already switched off.
fn more_tools(init: &Value, other_tools: &[String]) -> Vec<String> {
    init["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|t| !TOOLS.contains(t) && !other_tools.iter().any(|o| o == t))
        .map(String::from)
        .collect()
}

/// What Claude Code is asked to do: find any channels not yet known, read
/// each from where the last read stopped, and find out who the user is.
fn prompt(channels: &[SlackChannel], know_me: bool, oldest: &str) -> String {
    let mut steps = Vec::new();
    if !know_me {
        steps.push("Call slack_read_user_profile with no arguments.".to_string());
    }
    for channel in channels {
        let from = if channel.seen.is_empty() { oldest } else { &channel.seen };
        if channel.id.is_empty() {
            steps.push(format!(
                "Find the channel named exactly #{name} with slack_search_channels (keywords [\"{name}\"], \
                 natural_language_query \"\", channel_types \"public_channel,private_channel\", response_format \
                 \"concise\"), then call slack_read_channel on its ID with oldest \"{from}\" and limit 100.",
                name = channel.name
            ));
        } else {
            steps.push(format!("Call slack_read_channel with channel_id \"{}\", oldest \"{from}\" and limit 100.", channel.id));
        }
    }
    format!(
        "Make these Slack tool calls, several at once where you can. Use response_format \"detailed\" when reading \
         channels. Do not summarise anything; when the calls are done, reply only DONE.\n\n- {}",
        steps.join("\n- ")
    )
}

/// One message as `slack_read_channel` writes it out.
#[derive(Debug, PartialEq)]
struct Message {
    author: String,
    user: String,
    ts: String,
    text: String,
}

/// How the lines after a message's own text begin.
const AFTER_TEXT: [&str; 7] = ["Thread: ", "Reactions: ", "Files: ", "App notification from ", "Attachments: ", "Attachment: ", "Edited"];

/// The channel's ID and its messages from what `slack_read_channel` returned.
fn parse_channel(output: &str) -> (String, Vec<Message>) {
    // The tool answers with JSON whose `messages` field is the text.
    let text = serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|v| v["messages"].as_str().map(String::from))
        .unwrap_or_else(|| output.to_string());
    let id = text
        .lines()
        .next()
        .and_then(|first| first.strip_prefix("Channel: "))
        .and_then(|rest| rest.rsplit_once('(').map(|(_, id)| id.trim_end_matches(')').trim().to_string()))
        .unwrap_or_default();
    let messages = text
        .split("=== Message from ")
        .skip(1)
        .filter_map(|chunk| {
            let (head, body) = chunk.split_once("===")?;
            // "Name <email> (U123) at 2026-12-02 19:55:55 CAT "
            let (who, _) = head.rsplit_once(" at ")?;
            let (author, user) = who.rsplit_once(" (")?;
            let author = author.split(" <").next().unwrap_or(author).trim().to_string();
            let user = user.trim_end_matches(')').to_string();
            let mut ts = String::new();
            let mut text = Vec::new();
            for line in body.lines() {
                if let Some(t) = line.strip_prefix("Message TS: ") {
                    ts = t.trim().to_string();
                } else if let Some(line) = line.strip_prefix('>') {
                    let line = line.strip_prefix(' ').unwrap_or(line);
                    // What follows the message is about it: its thread,
                    // reactions, files and link previews. A preview of a
                    // pull request can link others nobody asked about.
                    if AFTER_TEXT.iter().any(|p| line.starts_with(p)) {
                        break;
                    }
                    text.push(line);
                }
            }
            (!ts.is_empty()).then(|| Message { author, user, ts, text: text.join("\n") })
        })
        .collect();
    (id, messages)
}

/// The channels `slack_search_channels` found, by name.
fn parse_found(output: &str) -> Vec<(String, String)> {
    let text = serde_json::from_str::<Value>(output).ok().and_then(|v| v["results"].as_str().map(String::from)).unwrap_or_else(|| output.to_string());
    text.lines()
        .filter_map(|line| {
            let rest = &line[line.find('#')? + 1..];
            let (name, rest) = rest.split_once(" (")?;
            let id = rest.split(')').next()?;
            // Headings such as "## Channels (1 results)" are not channels.
            let is_id = id.starts_with(['C', 'G']) && id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
            is_id.then(|| (name.trim().to_string(), id.to_string()))
        })
        .collect()
}

fn parse_me(output: &str) -> Option<String> {
    let text = serde_json::from_str::<Value>(output).ok().and_then(|v| v["result"].as_str().map(String::from)).unwrap_or_else(|| output.to_string());
    text.lines().find_map(|l| l.strip_prefix("User ID: ")).map(|id| id.trim().to_string()).filter(|id| !id.is_empty())
}

/// Every pull request a message links, as (`owner/name` lowercased, number).
fn pull_requests(text: &str) -> Vec<(String, i64)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("github.com/") {
        let mut parts = text[at + "github.com/".len()..].splitn(4, '/');
        let (Some(owner), Some(name), Some("pull"), Some(rest)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
        if let (true, true, Ok(number)) = (valid(owner), valid(name), number.parse::<i64>()) {
            let pr = (format!("{owner}/{name}").to_lowercase(), number);
            if !found.contains(&pr) {
                found.push(pr);
            }
        }
    }
    found
}

/// The people a message mentions, by Slack ID.
fn mentions(text: &str) -> Vec<String> {
    text.match_indices("<@")
        .filter_map(|(at, _)| {
            let id: String = text[at + 2..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            (!id.is_empty()).then_some(id)
        })
        .collect()
}

/// Slack's markup turned into what a person sees: `<url|label>` as the
/// label, `<@U1|Name>` as @Name, and group mentions as @here and the like.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let inner = &rest[start + 1..start + end];
        // Only links and mentions are markup; "trino <> clickhouse" is text.
        if !["http", "mailto:", "@", "!", "#"].iter().any(|p| inner.starts_with(p)) {
            out.push('<');
            rest = &rest[start + 1..];
            continue;
        }
        let (target, label) = inner.split_once('|').map_or((inner, None), |(t, l)| (t, Some(l)));
        out.push_str(&match (target.chars().next(), label) {
            (Some('@'), Some(label)) => format!("@{label}"),
            (Some('!'), Some(label)) => label.to_string(),
            (Some('!'), None) if target.starts_with("!subteam") => "@team".to_string(),
            (Some('!'), None) => format!("@{}", &target[1..]),
            (_, Some(label)) => label.to_string(),
            (_, None) => target.to_string(),
        });
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    let out = out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">");
    let out = out.trim();
    if out.chars().count() > 280 {
        format!("{}…", out.chars().take(279).collect::<String>().trim_end())
    } else {
        out.to_string()
    }
}

/// The asks in one channel's messages. A message the user wrote, or one
/// meant for other people by name, is not an ask of the user.
fn asks_in(channel: &SlackChannel, messages: &[Message], me: &str) -> Vec<SlackAsk> {
    let mut asks = Vec::new();
    for message in messages {
        if message.user == me || message.user == "USLACKBOT" || message.user.starts_with('B') {
            continue;
        }
        let named = mentions(&message.text);
        let mentions_me = !me.is_empty() && named.iter().any(|n| n == me);
        if !named.is_empty() && !mentions_me {
            continue;
        }
        for (repo, number) in pull_requests(&message.text) {
            asks.push(SlackAsk {
                repo,
                number,
                channel: channel.name.clone(),
                channel_id: channel.id.clone(),
                author: message.author.clone(),
                text: plain(&message.text),
                ts: message.ts.clone(),
                link: format!("https://slack.com/archives/{}/p{}", channel.id, message.ts.replace('.', "")),
                mentions_me,
            });
        }
    }
    asks
}

fn ts_secs(ts: &str) -> u64 {
    ts.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// What GitHub says about one pull request, as far as asks go.
#[derive(Debug, Default)]
struct Pr {
    title: String,
    author: String,
    url: String,
    updated_at: String,
    /// Open, not a draft, not the user's, and still short of the approval it
    /// needs, the user's included.
    wants_review: bool,
}

fn pr_from(node: &Value) -> Pr {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    Pr {
        title: text(&node["title"]),
        author: text(&node["author"]["login"]),
        url: text(&node["url"]),
        updated_at: text(&node["updatedAt"]),
        wants_review: node["state"] == "OPEN"
            && node["isDraft"] != true
            && node["viewerDidAuthor"] != true
            && node["reviewDecision"] != "APPROVED"
            && node["viewerLatestReview"]["state"] != "APPROVED",
    }
}

/// Looks up every asked-about pull request on GitHub in one query.
async fn on_github(prs: &[(String, i64)]) -> Result<HashMap<(String, i64), Pr>, String> {
    let mut found = HashMap::new();
    for chunk in prs.chunks(40) {
        let fields = "state isDraft title url updatedAt author{login} viewerDidAuthor reviewDecision viewerLatestReview{state}";
        let body: Vec<String> = chunk
            .iter()
            .enumerate()
            .filter_map(|(i, (repo, number))| {
                let (owner, name) = repo.split_once('/')?;
                Some(format!("p{i}: repository(owner: \"{owner}\", name: \"{name}\") {{ pullRequest(number: {number}) {{ {fields} }} }}"))
            })
            .collect();
        let query = format!("query {{ {} }}", body.join(" "));
        let output = tokio::process::Command::new("gh")
            .args(["api", "graphql", "-f", &format!("query={query}")])
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(45), output)
            .await
            .map_err(|_| "GitHub took too long to answer.".to_string())?
            .map_err(|e| format!("Could not run the GitHub CLI (gh): {e}"))?;
        // A pull request that cannot be seen fails only its own part.
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        if answer["data"].is_null() {
            return Err(format!("GitHub: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        for (i, pr) in chunk.iter().enumerate() {
            let node = &answer["data"][format!("p{i}")]["pullRequest"];
            if node.is_object() {
                found.insert(pr.clone(), pr_from(node));
            }
        }
    }
    Ok(found)
}

/// Checks the watched channels once and updates the inbox.
pub async fn sync<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (names, mut data, use_api_key) = {
        let store = state.store.lock().unwrap();
        let names: Vec<String> = store
            .data
            .settings
            .slack_channels
            .iter()
            .map(|c| c.trim().trim_start_matches('#').to_lowercase())
            .filter(|c| !c.is_empty())
            .collect();
        (names, store.data.slack.clone(), store.data.settings.use_api_key)
    };
    // Channels no longer watched are forgotten, with what was found in them.
    data.channels.retain(|c| names.contains(&c.name));
    for name in &names {
        if !data.channels.iter().any(|c| &c.name == name) {
            data.channels.push(SlackChannel { name: name.clone(), ..Default::default() });
        }
    }
    data.asks.retain(|a| names.contains(&a.channel));

    if !names.is_empty() {
        let oldest = (now_ms() / 1000).saturating_sub(LOOK_BACK_SECS).to_string();
        let ask = prompt(&data.channels, !data.me.is_empty(), &oldest);
        // The first run learns which other tools to switch off; the second,
        // with them off, is the cheap one.
        let mut calls = None;
        for _ in 0..3 {
            match run(&ask, &data.other_tools, use_api_key).await? {
                Run::Done(done) => {
                    calls = Some(done);
                    break;
                }
                Run::MoreTools(extra) => {
                    data.other_tools.extend(extra);
                    // Kept even if this check fails, so the next is cheap.
                    state.store.lock().unwrap().data.slack.other_tools = data.other_tools.clone();
                }
            }
        }
        let calls = calls.ok_or("Claude Code kept offering tools it was asked not to.")?;
        for call in calls.iter().filter(|c| c.tool == WHO_AM_I) {
            if let Some(me) = parse_me(&call.output) {
                data.me = me;
            }
        }
        for call in calls.iter().filter(|c| c.tool == FIND_CHANNEL) {
            for (name, id) in parse_found(&call.output) {
                if let Some(channel) = data.channels.iter_mut().find(|c| c.name == name.to_lowercase() && c.id.is_empty()) {
                    channel.id = id;
                }
            }
        }
        let mut read_any = false;
        for call in calls.iter().filter(|c| c.tool == READ_CHANNEL) {
            let (id, messages) = parse_channel(&call.output);
            let id = if id.is_empty() { call.input["channel_id"].as_str().unwrap_or("").to_string() } else { id };
            let Some(channel) = data.channels.iter_mut().find(|c| c.id == id) else { continue };
            read_any = true;
            if let Some(newest) = messages.iter().map(|m| m.ts.clone()).max_by(|a, b| a.partial_cmp(b).unwrap()) {
                if ts_secs(&newest) >= ts_secs(&channel.seen) {
                    channel.seen = newest;
                }
            }
            for ask in asks_in(channel, &messages, &data.me) {
                if !data.asks.iter().any(|a| a.ts == ask.ts && a.channel_id == ask.channel_id && a.repo == ask.repo && a.number == ask.number) {
                    data.asks.push(ask);
                }
            }
        }
        if !read_any {
            let missing: Vec<String> = data.channels.iter().filter(|c| c.id.is_empty()).map(|c| format!("#{}", c.name)).collect();
            return Err(if missing.is_empty() {
                "Could not read the Slack channels.".into()
            } else {
                format!("Could not find {} in Slack.", missing.join(", "))
            });
        }
    }
    let horizon = (now_ms() / 1000).saturating_sub(LOOK_BACK_SECS);
    data.asks.retain(|a| ts_secs(&a.ts) >= horizon);

    let mut prs: Vec<(String, i64)> = data.asks.iter().map(|a| (a.repo.clone(), a.number)).collect();
    prs.sort();
    prs.dedup();
    let github = if prs.is_empty() { HashMap::new() } else { on_github(&prs).await? };

    let added = {
        let mut store = state.store.lock().unwrap();
        let announce = store.data.slack.synced;
        let added = merge(&mut store.data.inbox, &data.asks, &github);
        data.synced = true;
        store.data.slack = data;
        store.save()?;
        if announce { added } else { Vec::new() }
    };
    let _ = app.emit("inbox-changed", json!({ "notify": added }));
    Ok(())
}

/// Brings the inbox in line with the asks: each pull request asked about in
/// Slack that still wants a review is in it, with the asks attached, newest
/// first. One that came only from Slack leaves when it no longer wants a
/// review, unless an agent has worked on it. Returns the items added.
fn merge(inbox: &mut Vec<InboxItem>, asks: &[SlackAsk], github: &HashMap<(String, i64), Pr>) -> Vec<InboxItem> {
    let mut wanted: HashMap<String, Vec<SlackAsk>> = HashMap::new();
    for ask in asks {
        if github.get(&(ask.repo.clone(), ask.number)).is_some_and(|pr| pr.wants_review) {
            wanted.entry(format!("rr:{}#{}", ask.repo, ask.number)).or_default().push(ask.clone());
        }
    }
    for asks in wanted.values_mut() {
        asks.sort_by(|a, b| b.ts.partial_cmp(&a.ts).unwrap());
    }
    for item in inbox.iter_mut() {
        item.slack = wanted.get(&item.key).cloned().unwrap_or_default();
    }
    inbox.retain(|item| item.source != "slack" || !item.slack.is_empty() || item.chat_id.is_some());
    let mut added = Vec::new();
    let mut keys: Vec<&String> = wanted.keys().collect();
    keys.sort();
    for key in keys {
        if inbox.iter().any(|i| &i.key == key) {
            continue;
        }
        let asks = &wanted[key];
        let first = &asks[0];
        let pr = &github[&(first.repo.clone(), first.number)];
        let item = InboxItem {
            id: uuid::Uuid::new_v4().to_string(),
            kind: "review_request".into(),
            key: key.clone(),
            repo: first.repo.clone(),
            number: first.number,
            title: pr.title.clone(),
            author: pr.author.clone(),
            url: if pr.url.is_empty() { format!("https://github.com/{}/pull/{}", first.repo, first.number) } else { pr.url.clone() },
            status: "new".into(),
            created_at: now_ms(),
            updated_at: pr.updated_at.clone(),
            direct: asks.iter().any(|a| a.mentions_me),
            source: "slack".into(),
            slack: asks.clone(),
            ..Default::default()
        };
        inbox.push(item.clone());
        added.push(item);
    }
    added
}

/// Whether there is anything to check: channels to watch, or asks left
/// over from channels no longer watched, which a check clears away.
fn wanted<R: Runtime>(app: &AppHandle<R>) -> bool {
    let store = app.state::<AppState>();
    let store = store.store.lock().unwrap();
    !store.data.settings.slack_channels.is_empty() || !store.data.slack.asks.is_empty()
}

/// Checks once, if there is anything to check, and says in the inbox if it
/// could not. Only one check runs at a time.
async fn check<R: Runtime>(app: &AppHandle<R>) {
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = RUNNING.lock().await;
    let outcome = if wanted(app) { sync(app).await } else { Ok(()) };
    if crate::set_problem(app, "slack", outcome.err()) {
        let _ = app.emit("inbox-changed", json!({ "notify": [] }));
    }
}

/// Checks now, without waiting for it: after the channels change, or when
/// the user refreshes the inbox.
pub fn check_soon<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { check(&app).await });
}

/// Checks Slack every few minutes for as long as the app runs.
pub fn start<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            check(&app).await;
            tokio::time::sleep(POLL_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: &str = r#"{"messages":"Channel: #team-hogql (C0BT25DLQQ0)\n\n=== Message from tue <tue@posthog.com> (U01) at 2026-12-01 15:48:41 CAT === \nMessage TS: 1796200000.000100\n> <https:\/\/github.com\/PostHog\/posthog\/pull\/145417|github.com\/PostHog\/posthog\/pull\/145417>\n>\n> Need a hogql approval on this one :blob_pls:\n> Reactions: stampstamp (1)\n> App notification from App (https:\/\/github.com\/PostHog\/posthog\/pull\/145417): moves columns (<https:\/\/github.com\/PostHog\/posthog\/pull\/145223|#145223>)\n\n=== Message from haacked <phil.h@posthog.com> (U02) at 2026-12-02 18:35:41 CAT === \nMessage TS: 1796210000.000200\n> <@U011AGL2T4G|Marius Andra> can you take another look at <https:\/\/github.com\/PostHog\/posthog\/pull\/144873|github.com\/PostHog\/posthog\/pull\/144873>?\n\n=== Message from George Munyoro <george.t@posthog.com> (UME) at 2026-12-02 15:21:31 CAT === \nMessage TS: 1796220000.000300\n> stamps please <https:\/\/github.com\/PostHog\/posthog\/pull\/145339>\n\n=== Message from Reece Jones <reece@posthog.com> (U03) at 2026-12-01 20:54:25 CAT === \nMessage TS: 1796230000.000400\n> <@UME|George Munyoro> <!subteam^S0ATYJTVCM9> I need a review on <https:\/\/github.com\/PostHog\/posthog\/pull\/138939|this PR> &amp; <https:\/\/github.com\/PostHog\/posthog\/pull\/140574|this one>\n\n=== Message from Slackbot (USLACKBOT) at 2026-12-02 18:45:09 CAT === \nMessage TS: 1796240000.000500\n> A huddle started","pagination_info":"End"}"#;

    fn channel() -> SlackChannel {
        SlackChannel { name: "team-hogql".into(), id: "C0BT25DLQQ0".into(), seen: String::new() }
    }

    #[test]
    fn messages_are_read_from_the_tool_output() {
        let (id, messages) = parse_channel(READ);
        assert_eq!(id, "C0BT25DLQQ0");
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0].author, "tue");
        assert_eq!(messages[0].user, "U01");
        assert_eq!(messages[0].ts, "1796200000.000100");
        assert!(messages[0].text.ends_with("Need a hogql approval on this one :blob_pls:"), "nothing after the text: {}", messages[0].text);
    }

    #[test]
    fn only_asks_of_the_user_count() {
        let (_, messages) = parse_channel(READ);
        let asks = asks_in(&channel(), &messages, "UME");
        let found: Vec<(i64, bool)> = asks.iter().map(|a| (a.number, a.mentions_me)).collect();
        // Not 144873 (asked of Marius), 145339 (the user's own post) or the huddle.
        assert_eq!(found, vec![(145417, false), (138939, true), (140574, true)]);
        assert_eq!(asks[0].text, "github.com/PostHog/posthog/pull/145417\n\nNeed a hogql approval on this one :blob_pls:");
        assert_eq!(asks[1].text, "@George Munyoro @team I need a review on this PR & this one");
        assert_eq!(plain("trino <> clickhouse, a < b > c <https://x.y|link>"), "trino <> clickhouse, a < b > c link");
        assert_eq!(asks[0].repo, "posthog/posthog");
        assert_eq!(asks[0].link, "https://slack.com/archives/C0BT25DLQQ0/p1796200000000100");
    }

    #[test]
    fn pull_request_links_are_found_once_each() {
        let text = "<https://github.com/PostHog/posthog/pull/1|x> https://github.com/PostHog/posthog/pull/1/files and \
                    github.com/o/r/pull/22) but not github.com/o/r/issues/3";
        assert_eq!(pull_requests(text), vec![("posthog/posthog".to_string(), 1), ("o/r".to_string(), 22)]);
    }

    #[test]
    fn channels_and_the_user_are_found() {
        let found = r##"{"results":"# Search Results for: \n\n## Channels (1 results)\n1. #team-hogql (C0BT25DLQQ0) - public_channel - Creator: X - 2026-08-24 - Not Archived\n"}"##;
        assert_eq!(parse_found(found), vec![("team-hogql".to_string(), "C0BT25DLQQ0".to_string())]);
        assert_eq!(parse_me(r#"{"result":"User ID: U0A4VE35CEQ\nUsername: george.t\n"}"#).as_deref(), Some("U0A4VE35CEQ"));
    }

    #[test]
    fn the_prompt_finds_unknown_channels_and_reads_from_where_it_stopped() {
        let channels = vec![
            SlackChannel { name: "team-hogql".into(), id: "C1".into(), seen: "100.5".into() },
            SlackChannel { name: "team-query-performance".into(), ..Default::default() },
        ];
        let asked = prompt(&channels, false, "42");
        assert!(asked.contains("slack_read_user_profile"));
        assert!(asked.contains("channel_id \"C1\", oldest \"100.5\""));
        assert!(asked.contains("#team-query-performance with slack_search_channels") && asked.contains("oldest \"42\""));
        assert!(!prompt(&channels, true, "42").contains("slack_read_user_profile"));
    }

    fn ask(number: i64, ts: &str) -> SlackAsk {
        SlackAsk { repo: "o/r".into(), number, channel: "c".into(), ts: ts.into(), ..Default::default() }
    }

    #[test]
    fn the_inbox_holds_what_still_wants_a_review() {
        let open = |title: &str| Pr { title: title.into(), wants_review: true, ..Default::default() };
        let github = HashMap::from([
            (("o/r".to_string(), 1), open("One")),
            (("o/r".to_string(), 2), Pr { wants_review: false, ..Default::default() }),
            (("o/r".to_string(), 3), open("Three")),
        ]);
        let from_github = InboxItem { key: "rr:o/r#3".into(), kind: "review_request".into(), ..Default::default() };
        let gone = InboxItem { key: "rr:o/r#9".into(), source: "slack".into(), slack: vec![ask(9, "1")], ..Default::default() };
        let mut inbox = vec![from_github, gone];
        let added = merge(&mut inbox, &[ask(1, "5"), ask(1, "7"), ask(2, "6"), ask(3, "8")], &github);
        assert_eq!(added.len(), 1);
        assert_eq!((added[0].number, added[0].title.as_str(), added[0].source.as_str()), (1, "One", "slack"));
        assert_eq!(added[0].slack.iter().map(|a| a.ts.as_str()).collect::<Vec<_>>(), vec!["7", "5"], "newest ask first");
        let keys: Vec<&str> = inbox.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, vec!["rr:o/r#3", "rr:o/r#1"], "#9 no longer wants a review and #2 never did");
        assert_eq!(inbox[0].slack.len(), 1, "a GitHub request gets its Slack ask attached");
    }
}

#[cfg(test)]
mod live {
    /// Reads the watched channels for real, read-only, and prints the asks:
    /// PRODUCTOR_SLACK_CHANNELS=team-hogql,team-query-performance.
    #[test]
    #[ignore]
    fn print_asks() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let names = std::env::var("PRODUCTOR_SLACK_CHANNELS").unwrap_or("team-hogql".into());
            let mut channels: Vec<super::SlackChannel> =
                names.split(',').map(|n| super::SlackChannel { name: n.into(), ..Default::default() }).collect();
            let oldest = ((crate::now_ms() / 1000) - 3 * 24 * 3600).to_string();
            let ask = super::prompt(&channels, false, &oldest);
            let mut others = Vec::new();
            let calls = loop {
                match super::run(&ask, &others, false).await.unwrap() {
                    super::Run::Done(calls) => break calls,
                    super::Run::MoreTools(extra) => {
                        println!("switching off {} more tools", extra.len());
                        others.extend(extra)
                    }
                }
            };
            let me = calls.iter().find(|c| c.tool == super::WHO_AM_I).and_then(|c| super::parse_me(&c.output)).unwrap_or_default();
            println!("me: {me}");
            for call in calls.iter().filter(|c| c.tool == super::FIND_CHANNEL) {
                for (name, id) in super::parse_found(&call.output) {
                    if let Some(c) = channels.iter_mut().find(|c| c.name == name) {
                        c.id = id;
                    }
                }
            }
            let mut prs = Vec::new();
            for call in calls.iter().filter(|c| c.tool == super::READ_CHANNEL) {
                let (id, messages) = super::parse_channel(&call.output);
                let channel = channels.iter().find(|c| c.id == id).cloned().unwrap_or_default();
                println!("#{} ({id}): {} messages", channel.name, messages.len());
                for ask in super::asks_in(&channel, &messages, &me) {
                    println!("  {}#{} by {}: {}", ask.repo, ask.number, ask.author, ask.text.replace('\n', " "));
                    prs.push((ask.repo, ask.number));
                }
            }
            prs.sort();
            prs.dedup();
            for (pr, state) in super::on_github(&prs).await.unwrap() {
                println!("{}#{} wants review: {} ({})", pr.0, pr.1, state.wants_review, state.title);
            }
        });
    }
}
