//! Tracks the agent process behind each chat. Claude Code chats keep one
//! long-lived process speaking its stream-json protocol over stdin/stdout;
//! Codex chats (see `codex.rs`) run one process per turn; Antigravity chats
//! (see `antigravity.rs`) keep one long-lived `agy acp` process each.

use crate::{antigravity, codex, git, inbox, now_ms, pr, AppState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use base64::Engine;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

/// Why Claude Code last refused fast mode, if it did: known only once an
/// agent has started with it asked for.
static FAST_REFUSED: Mutex<Option<String>> = Mutex::new(None);

pub fn fast_refused() -> Option<String> {
    FAST_REFUSED.lock().unwrap().clone()
}

pub(crate) struct AgentHandle {
    /// Process id, for stopping it when the app exits.
    pub(crate) pid: Option<u32>,
    /// Distinguishes this process from an earlier one for the same chat.
    pub(crate) generation: String,
    /// Lines for Claude Code's stdin or, for an Antigravity chat, commands
    /// for the task that speaks ACP to it (see `antigravity::Op`).
    pub(crate) stdin: mpsc::UnboundedSender<String>,
    pub(crate) kill: Option<oneshot::Sender<()>>,
    /// Requests waiting on the user, by request id: the tool and its input.
    pub(crate) pending: HashMap<String, (String, Value)>,
    /// When the process last started or finished a turn.
    pub(crate) last_used: std::time::Instant,
    /// Work the agent left running in the background (subagents, shell
    /// commands), as the UI shows it. It reports back in a turn of its own
    /// when the work finishes.
    pub(crate) background: Vec<Value>,
    /// The process runs a single turn and takes no further input, so the
    /// only way to interrupt it is to kill it.
    pub(crate) one_shot: bool,
    /// The chat runs on Antigravity, whose process speaks ACP.
    pub(crate) acp: bool,
}

#[derive(Default)]
pub struct Agents {
    pub(crate) procs: Mutex<HashMap<String, AgentHandle>>,
    pub(crate) statuses: Mutex<HashMap<String, String>>,
}

impl Agents {
    /// Requests still waiting on the user, by chat, in the shape the UI
    /// keeps them: so a window that reloads can show them again.
    pub fn pending(&self) -> HashMap<String, Vec<Value>> {
        self.procs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, handle)| !handle.pending.is_empty())
            .map(|(chat, handle)| {
                let requests = handle
                    .pending
                    .iter()
                    .map(|(id, (tool, input))| json!({ "requestId": id, "toolName": tool, "input": input }))
                    .collect();
                (chat.clone(), requests)
            })
            .collect()
    }

    pub fn statuses(&self) -> HashMap<String, String> {
        self.statuses.lock().unwrap().clone()
    }

    /// Registers a process that runs a single turn. The returned receiver
    /// fires if the turn should be abandoned; the generation identifies this
    /// registration to `unregister`.
    pub fn register_one_shot(&self, chat_id: &str) -> (String, oneshot::Receiver<()>) {
        let (stdin, _) = mpsc::unbounded_channel();
        let (kill, killed) = oneshot::channel();
        let generation = uuid::Uuid::new_v4().to_string();
        self.procs.lock().unwrap().insert(
            chat_id.to_string(),
            AgentHandle {
                pid: None,
                generation: generation.clone(),
                stdin,
                kill: Some(kill),
                pending: HashMap::new(),
                last_used: std::time::Instant::now(),
                background: Vec::new(),
                one_shot: true,
                acp: false,
            },
        );
        (generation, killed)
    }

    pub fn unregister(&self, chat_id: &str, generation: &str) {
        let mut procs = self.procs.lock().unwrap();
        if procs.get(chat_id).is_some_and(|h| h.generation == generation) {
            procs.remove(chat_id);
        }
    }

    /// Stops long-lived agent processes that have sat idle for `limit`. Each
    /// holds memory while it waits; the conversation resumes from its
    /// session when the next message starts a new one.
    pub fn reap_idle(&self, limit: std::time::Duration) {
        let statuses = self.statuses.lock().unwrap().clone();
        let mut procs = self.procs.lock().unwrap();
        let idle: Vec<String> = procs
            .iter()
            // Stopping one with work in the background would lose that work.
            .filter(|(id, h)| {
                !h.one_shot && h.background.is_empty() && h.last_used.elapsed() > limit && statuses.get(*id).is_none_or(|s| s == "idle")
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in idle {
            if let Some(mut handle) = procs.remove(&id) {
                if let Some(kill) = handle.kill.take() {
                    let _ = kill.send(());
                }
            }
        }
    }

    /// Work running in the background, by chat, for a window that reloads.
    pub fn background(&self) -> HashMap<String, Vec<Value>> {
        self.procs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, h)| !h.background.is_empty())
            .map(|(id, h)| (id.clone(), h.background.clone()))
            .collect()
    }

    /// Ends every agent process at once, without waiting on the runtime.
    /// For when the app is exiting and its tasks will not get to run.
    pub fn stop_all_now(&self) {
        for (_, handle) in self.procs.lock().unwrap().drain() {
            if let Some(pid) = handle.pid {
                let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
            }
        }
    }

    pub(crate) fn touch(&self, chat_id: &str) {
        if let Some(handle) = self.procs.lock().unwrap().get_mut(chat_id) {
            handle.last_used = std::time::Instant::now();
        }
    }

    pub fn stop(&self, chat_id: &str) {
        if let Some(mut handle) = self.procs.lock().unwrap().remove(chat_id) {
            if let Some(kill) = handle.kill.take() {
                let _ = kill.send(());
            }
        }
    }
}

pub(crate) fn emit_event<R: Runtime>(app: &AppHandle<R>, chat_id: &str, event: &Value) {
    let _ = app.emit("agent-event", json!({ "chatId": chat_id, "event": event }));
}

/// Persists an event to the chat's transcript and forwards it to the UI.
pub(crate) fn record<R: Runtime>(app: &AppHandle<R>, chat_id: &str, event: &Value) {
    app.state::<AppState>().store.lock().unwrap().append_event(chat_id, event);
    emit_event(app, chat_id, event);
}

pub(crate) fn set_status<R: Runtime>(app: &AppHandle<R>, chat_id: &str, status: &str) {
    app.state::<AppState>()
        .agents
        .statuses
        .lock()
        .unwrap()
        .insert(chat_id.to_string(), status.to_string());
    let _ = app.emit("chat-status", json!({ "chatId": chat_id, "status": status }));
    inbox::on_status(app, chat_id, status);
}

pub(crate) const QUICK_CHAT_PROMPT: &str = "This is a quick chat. The current directory is a checkout of \
the user's repository that other quick chats share. You can read and search, run commands, use \
subagents, skills and connected tools (Slack, issue trackers, docs and so on). Anything that \
changes something, such as editing a file, a shell command that writes, or a tool that sends, \
posts or updates, is put to the user for approval first; just go ahead and they will be asked. \
For larger changes to the code, suggest promoting this chat to a workspace, which gets its own \
branch.";

const QUICK_CHAT_DENIAL: &str = "Quick chats cannot create or switch worktrees. The user can \
promote this chat to a workspace for that.";

/// Shell commands a read-only chat may run even though Claude Code cannot
/// prove them harmless itself, mostly because they talk to GitHub. A command
/// qualifies only if every part of it is on the list and it cannot write
/// through redirection or substitution.
fn read_only_command(command: &str) -> bool {
    const ALLOWED: &[&[&str]] = &[
        &["gh", "pr", "view"], &["gh", "pr", "diff"], &["gh", "pr", "checks"], &["gh", "pr", "list"],
        &["gh", "pr", "status"], &["gh", "issue", "view"], &["gh", "issue", "list"], &["gh", "run", "view"],
        &["gh", "run", "list"], &["gh", "repo", "view"], &["gh", "search"], &["gh", "api"],
        &["git", "fetch"], &["git", "log"], &["git", "diff"], &["git", "show"], &["git", "status"],
        &["git", "blame"], &["git", "rev-parse"], &["git", "merge-base"],
        // Claude Code passes these by itself; Antigravity asks about every
        // command, so its quick chats need them listed.
        &["git", "grep"], &["git", "ls-files"], &["git", "ls-tree"], &["git", "cat-file"], &["git", "remote", "get-url"],
        &["git", "remote", "-v"], &["git", "branch", "--show-current"], &["git", "hash-object"],
        &["head"], &["tail"], &["grep"], &["rg"], &["wc"], &["sort"], &["uniq"], &["cat"], &["jq"], &["cut"], &["ls"],
        &["cd"], &["pwd"], &["echo"], &["file"], &["stat"], &["tree"], &["du"], &["which"], &["basename"], &["dirname"],
        &["realpath"], &["find"], &["true"],
    ];
    // `find` can delete or run other programs.
    const FIND_WRITES: &[&str] = &["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf", "-fls"];
    // `gh api` reads by default but writes when given a method or fields.
    const GH_API_WRITES: &[&str] = &["-X", "--method", "-f", "-F", "--field", "--raw-field", "--input"];

    // Discarding or merging error output writes nothing worth guarding.
    let mut command = command.to_string();
    for harmless in ["2>&1", "2>/dev/null", "2> /dev/null"] {
        command = command.replace(harmless, " ");
    }
    // Inside single quotes nothing is special to the shell; inside double
    // quotes, substitution still is.
    let (outside, in_double) = unquoted(&command);
    if [">", "<("].iter().any(|s| outside.contains(s)) || ["`", "$("].iter().any(|s| outside.contains(s) || in_double.contains(s)) {
        return false;
    }
    let mut segments = split_unquoted(&command, &[';', '&', '|', '\n'])
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .peekable();
    if segments.peek().is_none() {
        return false;
    }
    segments.all(|segment| {
        let words: Vec<&str> = segment.split_whitespace().collect();
        let words: Vec<&str> = words.iter().map(|w| w.trim_matches(|c| c == '"' || c == '\'')).collect();
        if words.starts_with(&["gh", "api"]) && words.iter().any(|w| GH_API_WRITES.contains(w)) {
            return false;
        }
        if words.first() == Some(&"find") && words.iter().any(|w| FIND_WRITES.contains(w)) {
            return false;
        }
        ALLOWED.iter().any(|prefix| words.starts_with(prefix))
    })
}

/// Whether a connected (MCP) tool only looks things up, judged by its name,
/// since that is all a permission request says about it: it must name a
/// way of reading (`slack_search_public`, `get_issue`) and no way of
/// changing anything (`slack_send_message`, `run_sql`).
fn mcp_tool_reads(tool: &str) -> bool {
    const READS: &[&str] = &[
        "get", "list", "search", "read", "fetch", "query", "find", "view", "show", "describe", "inspect",
        "explain", "check", "analyze", "analyse", "summarize", "summarise", "lookup", "retrieve", "count",
        "stats", "diff", "preview", "suggest", "browse", "resolve_library", "whoami", "me",
    ];
    const WRITES: &[&str] = &[
        "send", "create", "update", "delete", "remove", "post", "write", "edit", "set", "add", "save", "move",
        "merge", "reply", "forward", "share", "publish", "archive", "trash", "cancel", "assign", "mark",
        "label", "unlabel", "run", "exec", "execute", "deploy", "install", "rotate", "reset", "restore",
        "start", "stop", "upload", "download", "invite", "approve", "submit", "comment", "react", "schedule",
        "rename", "lock", "unlock", "ship", "replace", "complete", "provision", "disable", "enable", "apply",
        "convert", "duplicate", "copy", "push", "close", "respond", "spawn", "pin", "unpin", "draft",
    ];
    let Some(name) = tool.strip_prefix("mcp__") else { return false };
    let name = name.rsplit("__").next().unwrap_or(name);
    // Split snake, kebab and camel case into lowercase words.
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in name.chars() {
        if c == '_' || c == '-' || c == '.' || (c.is_uppercase() && !word.is_empty()) {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    words.push(word);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    has(READS) && !has(WRITES)
}

/// What a quick chat may do with a tool: use it unasked, ask the user, or
/// not at all.
#[derive(Debug, PartialEq)]
pub(crate) enum QuickChatRule {
    Allow,
    Ask,
    Deny,
}

/// Quick chats can do anything, but whatever changes something, including
/// their checkout's files, which other quick chats share, is put to the
/// user first. Claude Code already runs shell commands it
/// knows to be read-only without asking, so a Bash call that reaches us is
/// one it could not vouch for.
pub(crate) fn quick_chat_rule(tool: &str, input: &Value) -> QuickChatRule {
    match tool {
        "EnterWorktree" | "ExitWorktree" => QuickChatRule::Deny,
        "Read" | "Glob" | "Grep" | "LS" | "WebFetch" | "WebSearch" | "ToolSearch" | "Task" | "Agent" | "TodoWrite"
        | "Skill" | "LSP" | "ListMcpResourcesTool" | "ReadMcpResourceTool" | "BashOutput" | "KillShell" | "KillBash"
        | "TaskOutput" | "TaskStop" => QuickChatRule::Allow,
        "Bash" if read_only_command(input["command"].as_str().unwrap_or("")) => QuickChatRule::Allow,
        _ if mcp_tool_reads(tool) => QuickChatRule::Allow,
        _ => QuickChatRule::Ask,
    }
}

/// A command's text outside any quotes, and its text inside double quotes.
fn unquoted(command: &str) -> (String, String) {
    let (mut outside, mut double) = (String::new(), String::new());
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, _) => outside.push(c),
            (Some('"'), _) => double.push(c),
            _ => {}
        }
    }
    (outside, double)
}

/// Splits a command at any of `at` that is not inside quotes.
fn split_unquoted(command: &str, at: &[char]) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match quote {
            None if c == '\'' || c == '"' => quote = Some(c),
            Some(q) if c == q => quote = None,
            None if at.contains(&c) => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().unwrap().push(c);
    }
    parts
}

/// Workspaces run freely inside their worktree, but anything that reaches
/// other people (pushing, opening or merging a pull request, commenting on
/// GitHub) waits for the user.
pub(crate) fn needs_approval(tool: &str, input: &Value) -> bool {
    // `gh api` only reads unless it is given a method or fields to send.
    const GH_API_WRITES: &[&str] = &["-X", "--method", "-f", "-F", "--field", "--raw-field", "--input"];
    // A connected tool that sends or changes something (a Slack message, an
    // issue, a calendar invite) reaches other people too.
    if tool.starts_with("mcp__") {
        return !mcp_tool_reads(tool);
    }
    if tool != "Bash" {
        return false;
    }
    let command = input["command"].as_str().unwrap_or("");
    command
        .split(|c| matches!(c, ';' | '&' | '|' | '\n' | '(' | ')'))
        .any(|segment| {
            let words: Vec<&str> = segment.split_whitespace().collect();
            let has = |w: &str| words.contains(&w);
            let gh_pr = has("gh") && has("pr");
            (has("git") && has("push"))
                || (gh_pr && ["merge", "create", "comment", "review", "close", "ready", "edit"].iter().any(|w| has(w)))
                || (has("gh") && has("issue") && has("comment"))
                || (has("gh") && has("api") && words.iter().any(|w| GH_API_WRITES.contains(w)))
        })
}

/// Whether everything in a command that would need approval is an ordinary
/// push: no forcing, other than the lease form a rebase needs. A workspace
/// trusted to push may run these unasked.
pub(crate) fn only_pushes(input: &Value) -> bool {
    let command = input["command"].as_str().unwrap_or("");
    command
        .split(|c| matches!(c, ';' | '&' | '|' | '\n' | '(' | ')'))
        .filter(|segment| needs_approval("Bash", &json!({ "command": segment })))
        .all(|segment| {
            let words: Vec<&str> = segment.split_whitespace().collect();
            let forced = words.iter().any(|w| matches!(*w, "-f" | "--force" | "--delete" | "-d" | "--mirror") || w.starts_with('+'));
            words.contains(&"git") && words.contains(&"push") && !words.contains(&"gh") && !forced
        })
}

fn permission_response(request_id: &str, input: &Value, allow: bool) -> String {
    permission_decision(request_id, input, allow.then_some(()).ok_or("The user declined this action."))
}

fn permission_decision(request_id: &str, input: &Value, decision: Result<(), &str>) -> String {
    let response = match decision {
        Ok(()) => json!({ "behavior": "allow", "updatedInput": input }),
        Err(message) => json!({ "behavior": "deny", "message": message }),
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": response }
    })
    .to_string()
}

/// Starts the Claude Code process for a chat. Safe to call ahead of the
/// first message to hide the startup time.
pub fn start<R: Runtime>(app: &AppHandle<R>, chat_id: &str) -> Result<mpsc::UnboundedSender<String>, String> {
    // Synchronous commands run on the main thread, outside the runtime, and
    // spawning a tokio process there aborts the app.
    let runtime = tauri::async_runtime::handle();
    let _entered = runtime.inner().enter();
    let state = app.state::<AppState>();
    let (cwd, session_id, fork, quick, model, fast, plan, use_api_key, review_rules, voice) = {
        let store = state.store.lock().unwrap();
        let chat = store.chat(chat_id).ok_or("chat not found")?;
        let cwd = match &chat.workspace_id {
            Some(id) => store.workspace(id).ok_or("workspace not found")?.path.clone(),
            None => chat.cwd.clone().ok_or("chat has no directory")?,
        };
        (
            PathBuf::from(cwd),
            chat.session_id.clone(),
            chat.fork.clone(),
            chat.workspace_id.is_none(),
            chat.model.clone(),
            chat.fast,
            chat.plan,
            store.data.settings.use_api_key,
            crate::reviews::standing_prompt(&store.data.settings),
            store.data.settings.voice.clone(),
        )
    };

    let mut cmd = Command::new("claude");
    cmd.current_dir(&cwd)
        .args([
            "-p",
            "--input-format", "stream-json",
            "--output-format", "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--replay-user-messages",
            "--permission-prompt-tool", "stdio",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::account::apply(&mut cmd);
    // Run this way, Claude Code bills an API key in the environment in
    // preference to the user's subscription login. Productor runs on the
    // subscription however it was launched, unless told otherwise, so a key
    // picked up from the shell is kept away from the agent.
    if !use_api_key {
        cmd.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
    }
    // The voice narrated videos and spoken clips use.
    if !voice.trim().is_empty() {
        cmd.env("PRODUCTOR_VOICE", voice.trim());
    }
    // Every chat can search the user's others.
    let mut shared_prompt = format!("{}\n\n{review_rules}", crate::history::PROMPT);
    if let Some(videos) = crate::videos::prompt(chat_id) {
        shared_prompt = format!("{shared_prompt}\n\n{videos}");
    }
    if let Some(config) = crate::history::claude_config(app, chat_id) {
        cmd.arg(format!("--mcp-config={config}"));
    }
    if quick {
        cmd.args([
            "--permission-mode", "default",
            "--disallowedTools", "EnterWorktree,ExitWorktree",
            "--append-system-prompt", &format!("{QUICK_CHAT_PROMPT}\n\n{shared_prompt}"),
        ]);
    } else {
        cmd.args([
            "--permission-mode", if plan { "plan" } else { "acceptEdits" },
            "--disallowedTools", "EnterWorktree,ExitWorktree",
            "--append-system-prompt", &shared_prompt,
        ]);
    }
    if let Some(model) = &model {
        cmd.args(["--model", model]);
    }
    // Run this way, Claude Code only uses fast mode if asked to; there is no
    // flag for it, so it goes in as a setting.
    if fast == Some(true) {
        cmd.args(["--settings", r#"{"fastMode":true}"#]);
    }
    if let Some(id) = &session_id {
        cmd.args(["--resume", id]);
    } else if let Some(fork) = &fork {
        // Branch off the source conversation at the chosen message. Claude
        // Code reports the new session's id in its init event.
        cmd.args(["--resume", &fork.session_id, "--fork-session", "--resume-session-at", &fork.at_uuid]);
    }
    let mut child = cmd.spawn().map_err(|e| format!("failed to start claude: {e}"))?;

    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let (kill_tx, kill_rx) = oneshot::channel::<()>();

    tauri::async_runtime::spawn(async move {
        while let Some(line) = rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err()
                || stdin.write_all(b"\n").await.is_err()
                || stdin.flush().await.is_err()
            {
                break;
            }
        }
    });

    let stderr_task = tauri::async_runtime::spawn(async move {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let generation = uuid::Uuid::new_v4().to_string();
    let reader_generation = generation.clone();
    let reader_app = app.clone();
    let reader_chat = chat_id.to_string();
    tauri::async_runtime::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let read_all = async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(event) = serde_json::from_str::<Value>(&line) {
                    handle_event(&reader_app, &reader_chat, &cwd, quick, fast == Some(true), event).await;
                }
            }
        };
        let killed = tokio::select! {
            _ = read_all => false,
            _ = kill_rx => true,
        };
        if killed {
            let _ = child.kill().await;
        }
        let exit = child.wait().await.ok();

        // If the chat has since been restarted, its status and handle now
        // belong to the newer process.
        let state = reader_app.state::<AppState>();
        let abandoned = {
            let mut procs = state.agents.procs.lock().unwrap();
            match procs.get(&reader_chat) {
                Some(handle) if handle.generation != reader_generation => return,
                _ => procs.remove(&reader_chat).map_or(0, |h| h.background.len()),
            }
        };
        // Background work dies with the process that started it.
        if abandoned > 0 {
            let _ = reader_app.emit("background-tasks", json!({ "chatId": reader_chat, "tasks": [] }));
            let what = if abandoned == 1 { "1 background task".to_string() } else { format!("{abandoned} background tasks") };
            notice(&reader_app, &reader_chat, &format!("The agent stopped with {what} still running, so they did not finish."));
        }
        let was_busy = state
            .agents
            .statuses
            .lock()
            .unwrap()
            .get(&reader_chat)
            .is_some_and(|s| s != "idle");
        if was_busy && !killed {
            let stderr = stderr_task.await.unwrap_or_default();
            let tail: String = stderr.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            let code = exit.and_then(|s| s.code()).map_or("unknown".to_string(), |c| c.to_string());
            record(&reader_app, &reader_chat, &json!({
                "type": "productor_error",
                "message": format!("Claude Code exited unexpectedly (code {code}).\n{tail}").trim(),
                "ts": now_ms(),
            }));
        }
        set_status(&reader_app, &reader_chat, "idle");
    });

    state.agents.procs.lock().unwrap().insert(
        chat_id.to_string(),
        AgentHandle {
            pid,
            generation,
            stdin: tx.clone(),
            kill: Some(kill_tx),
            pending: HashMap::new(),
            last_used: std::time::Instant::now(),
            background: Vec::new(),
            one_shot: false,
            acp: false,
        },
    );
    Ok(tx)
}

async fn handle_event<R: Runtime>(
    app: &AppHandle<R>,
    chat_id: &str,
    cwd: &PathBuf,
    quick: bool,
    wants_fast: bool,
    event: Value,
) {
    let state = app.state::<AppState>();
    match event["type"].as_str().unwrap_or("") {
        // Token-level deltas drive the live view but are not worth persisting.
        "stream_event" => emit_event(app, chat_id, &event),
        "control_request" => {
            let request_id = event["request_id"].as_str().unwrap_or("").to_string();
            let request = &event["request"];
            if request["subtype"] != "can_use_tool" {
                return;
            }
            let input = request["input"].clone();
            let tool = request["tool_name"].as_str().unwrap_or("");
            let (trusted_to_push, full_auto) = {
                let store = state.store.lock().unwrap();
                let trusted = store
                    .chat(chat_id)
                    .and_then(|c| c.workspace_id.as_deref())
                    .and_then(|id| store.workspace(id))
                    .is_some_and(|w| w.auto_push);
                (trusted, store.data.settings.full_auto)
            };
            let mut procs = state.agents.procs.lock().unwrap();
            let Some(handle) = procs.get_mut(chat_id) else { return };
            // A question for the user, or a plan put up for approval, is
            // theirs to answer in any kind of chat.
            let for_the_user = matches!(tool, "AskUserQuestion" | "ExitPlanMode");
            let rule = if for_the_user {
                QuickChatRule::Ask
            } else if full_auto {
                QuickChatRule::Allow
            } else if quick {
                quick_chat_rule(tool, &input)
            } else if needs_approval(tool, &input) && !(trusted_to_push && only_pushes(&input)) {
                QuickChatRule::Ask
            } else {
                QuickChatRule::Allow
            };
            if rule == QuickChatRule::Deny {
                let _ = handle.stdin.send(permission_decision(&request_id, &input, Err(QUICK_CHAT_DENIAL)));
            } else if rule == QuickChatRule::Ask {
                handle.pending.insert(request_id, (tool.to_string(), input));
                drop(procs);
                emit_event(app, chat_id, &event);
                set_status(app, chat_id, "awaiting_permission");
            } else {
                let _ = handle.stdin.send(permission_response(&request_id, &input, true));
            }
        }
        "system" => {
            if event["subtype"] == "init" {
                // Fast mode can be refused, for instance by the account's
                // plan. Say so rather than letting the toggle silently lie.
                if wants_fast && event["fast_mode_state"].as_str().is_some_and(|s| s != "on") {
                    let why = match event["fast_mode_disabled_reason"].as_str().unwrap_or("") {
                        "extra_usage_disabled" => "extra usage is turned off for this account".to_string(),
                        "" => "Claude Code did not say why".to_string(),
                        other => other.replace('_', " "),
                    };
                    // Say it in a chat only the first time; after that the
                    // picker shows why the option is unavailable.
                    let first = FAST_REFUSED.lock().unwrap().replace(why.clone()).is_none();
                    if first {
                        notice(app, chat_id, &format!("Fast mode is not available: {why}. Running at normal speed."));
                    }
                    let mut store = state.store.lock().unwrap();
                    if let Some(chat) = store.chat_mut(chat_id) {
                        chat.fast = None;
                        let _ = store.save();
                    }
                }
                if let Some(id) = event["session_id"].as_str() {
                    let mut store = state.store.lock().unwrap();
                    if let Some(chat) = store.chat_mut(chat_id) {
                        if chat.session_id.as_deref() != Some(id) {
                            chat.session_id = Some(id.to_string());
                            chat.fork = None;
                            let _ = store.save();
                        }
                    }
                }
            } else if matches!(event["subtype"].as_str(), Some("background_tasks_changed" | "task_progress")) {
                update_background(app, chat_id, &event);
            } else if event["subtype"] == "commands_changed" {
                // The slash commands this agent accepts, for the composer.
                let commands: Vec<Value> = event["commands"]
                    .as_array()
                    .map(|all| all.iter().map(|c| json!({ "name": c["name"], "description": c["description"] })).collect())
                    .unwrap_or_default();
                let _ = app.emit("agent-commands", json!({ "chatId": chat_id, "commands": commands }));
            } else if event["subtype"] == "compact_boundary" {
                record(app, chat_id, &event);
            }
        }
        "assistant" | "user" => {
            // Between turns, the agent only speaks up on its own when work it
            // left in the background has finished. Mark where that starts.
            let between_turns = state.agents.statuses.lock().unwrap().get(chat_id).is_none_or(|s| s == "idle");
            if event["type"] == "assistant" && event["parent_tool_use_id"].is_null() && between_turns {
                record(app, chat_id, &json!({ "type": "productor_resumed", "ts": now_ms() }));
                set_status(app, chat_id, "running");
            }
            record(app, chat_id, &event)
        }
        "result" => finish_turn(app, chat_id, cwd, quick, &event).await,
        _ => {}
    }
}

/// Keeps the list of the chat's background work up to date and shows it.
/// `background_tasks_changed` gives the whole list; `task_progress` says what
/// one task is doing now.
fn update_background<R: Runtime>(app: &AppHandle<R>, chat_id: &str, event: &Value) {
    let state = app.state::<AppState>();
    let tasks = {
        let mut procs = state.agents.procs.lock().unwrap();
        let Some(handle) = procs.get_mut(chat_id) else { return };
        if event["subtype"] == "background_tasks_changed" {
            let previous = std::mem::take(&mut handle.background);
            handle.background = event["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|task| {
                    let id = task["task_id"].as_str().unwrap_or("");
                    let progress = previous.iter().find(|t| t["id"] == id).map_or(Value::Null, |t| t["progress"].clone());
                    let started = previous.iter().find(|t| t["id"] == id).map_or_else(|| json!(now_ms()), |t| t["startedAt"].clone());
                    json!({
                        "id": id,
                        "kind": task["task_type"],
                        "description": task["description"],
                        "progress": progress,
                        "startedAt": started,
                    })
                })
                .collect();
        } else {
            let id = event["task_id"].as_str().unwrap_or("");
            let Some(task) = handle.background.iter_mut().find(|t| t["id"] == id) else { return };
            task["progress"] = event["description"].clone();
        }
        handle.background.clone()
    };
    let _ = app.emit("background-tasks", json!({ "chatId": chat_id, "tasks": tasks }));
}

/// Records the end of a turn and, in a workspace, snapshots the worktree so
/// the chat can later be forked from this point with the code as it was.
/// Quick chats change nothing, so there is nothing to snapshot.
pub(crate) async fn finish_turn<R: Runtime>(app: &AppHandle<R>, chat_id: &str, cwd: &Path, quick: bool, result: &Value) {
    let state = app.state::<AppState>();
    record(app, chat_id, result);
    let turn = {
        let mut store = state.store.lock().unwrap();
        let turn = store.chat_mut(chat_id).map(|chat| {
            chat.turns += 1;
            chat.last_active = now_ms();
            chat.turns
        });
        let _ = store.save();
        turn
    };
    if let Some(turn) = turn.filter(|_| !quick) {
        let refname = format!("refs/productor/snapshots/{chat_id}/{turn}");
        match git::snapshot(cwd, &refname).await {
            Ok(sha) => record(app, chat_id, &json!({
                "type": "productor_snapshot",
                "turn": turn,
                "ref": refname,
                "sha": sha,
                "ts": now_ms(),
            })),
            Err(e) => eprintln!("snapshot failed for {chat_id}: {e}"),
        }
    }
    state.agents.touch(chat_id);
    inbox::on_turn_finished(app, chat_id, result);
    pr::on_turn_finished(app, chat_id);
    crate::naming::after_turn(app, chat_id);
    set_status(app, chat_id, "idle");
}

pub fn send_message<R: Runtime>(app: &AppHandle<R>, chat_id: &str, text: &str) -> Result<(), String> {
    send_message_with(app, chat_id, text, &[])
}

pub(crate) fn image_type(path: &str) -> Option<&'static str> {
    match Path::new(path).extension()?.to_str()?.to_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// Sends a message with files attached. Images are shown to the agent
/// directly; any other file is named so the agent can read it itself.
pub fn send_message_with<R: Runtime>(app: &AppHandle<R>, chat_id: &str, text: &str, attachments: &[String]) -> Result<(), String> {
    let state = app.state::<AppState>();
    let agent = state.store.lock().unwrap().chat(chat_id).ok_or("chat not found")?.agent.clone();
    let codex = agent == "codex";
    let acp = agent == "antigravity";
    if codex && is_busy(app, chat_id) {
        return Err("Codex is still working on the previous message.".into());
    }
    let (images, files): (Vec<&String>, Vec<&String>) = attachments.iter().partition(|p| image_type(p).is_some());
    // Read the images before committing to anything, so a missing file is
    // an error up front rather than half a message.
    let mut image_blocks = Vec::new();
    if !codex {
        for path in &images {
            let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
            if acp {
                image_blocks.push(json!({
                    "type": "image",
                    "mimeType": image_type(path),
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                }));
                continue;
            }
            image_blocks.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": image_type(path),
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                },
            }));
        }
    }
    let stdin = if codex {
        None
    } else {
        let existing = state.agents.procs.lock().unwrap().get(chat_id).map(|h| h.stdin.clone());
        Some(match existing {
            Some(stdin) => stdin,
            None if acp => antigravity::start(app, chat_id)?,
            None => start(app, chat_id)?,
        })
    };

    let note = {
        let mut store = state.store.lock().unwrap();
        let chat = store.chat_mut(chat_id).ok_or("chat not found")?;
        if chat.title.is_none() {
            let line = text.lines().next().unwrap_or("").trim();
            let title: String = if line.is_empty() { "Attachment".into() } else { line.chars().take(60).collect() };
            chat.title = Some(title);
            chat.auto_title = true;
        }
        chat.finished = false;
        chat.last_active = now_ms();
        let note = chat.pending_note.take();
        let _ = store.save();
        note
    };
    record(app, chat_id, &json!({ "type": "productor_user", "text": text, "attachments": attachments, "ts": now_ms() }));
    state.agents.touch(chat_id);
    set_status(app, chat_id, "running");

    // A conversation keeps the instructions it started with, so ones added
    // or changed since ride along with the messages that need them.
    let settings = state.store.lock().unwrap().data.settings.clone();
    let notes: Vec<String> = note
        .into_iter()
        .chain(crate::videos::note_for(text, chat_id))
        .chain(crate::reviews::note_for(text, &settings))
        .collect();
    let mut content = if notes.is_empty() {
        text.to_string()
    } else {
        format!("<system-note>{}</system-note>\n\n{text}", notes.join("\n\n"))
    };
    if !files.is_empty() {
        let list: Vec<String> = files.iter().map(|p| format!("- {p}")).collect();
        content = format!("{content}\n\nAttached files (read them as needed):\n{}", list.join("\n"));
    }
    match stdin {
        Some(stdin) if acp => {
            let mut blocks = vec![json!({ "type": "text", "text": content })];
            blocks.extend(image_blocks);
            stdin.send(antigravity::Op::Prompt(blocks).encode()).map_err(|_| "agent is not running".to_string())
        }
        Some(stdin) => {
            let body = if image_blocks.is_empty() {
                json!(content)
            } else {
                let mut blocks = vec![json!({ "type": "text", "text": content })];
                blocks.extend(image_blocks);
                json!(blocks)
            };
            let message = json!({ "type": "user", "message": { "role": "user", "content": body } });
            stdin.send(message.to_string()).map_err(|_| "agent is not running".to_string())
        }
        None => {
            codex::run_turn(app, chat_id, content, images.into_iter().cloned().collect());
            Ok(())
        }
    }
}

pub fn is_busy<R: Runtime>(app: &AppHandle<R>, chat_id: &str) -> bool {
    app.state::<AppState>().agents.statuses.lock().unwrap().get(chat_id).is_some_and(|s| s != "idle")
}

/// Adds a line to the transcript that is shown to the user but never sent to
/// the agent.
pub fn notice<R: Runtime>(app: &AppHandle<R>, chat_id: &str, text: &str) {
    record(app, chat_id, &json!({ "type": "productor_notice", "text": text, "ts": now_ms() }));
}

pub fn interrupt<R: Runtime>(app: &AppHandle<R>, chat_id: &str) {
    let state = app.state::<AppState>();
    let mut procs = state.agents.procs.lock().unwrap();
    if let Some(handle) = procs.get_mut(chat_id) {
        if handle.one_shot {
            if let Some(kill) = handle.kill.take() {
                let _ = kill.send(());
            }
            return;
        }
        if handle.acp {
            handle.pending.clear();
            let _ = handle.stdin.send(antigravity::Op::Cancel.encode());
            return;
        }
        // Anything waiting on approval is moot once the turn is interrupted.
        for (request_id, (_, input)) in handle.pending.drain() {
            let _ = handle.stdin.send(permission_response(&request_id, &input, false));
        }
        let request = json!({
            "type": "control_request",
            "request_id": uuid::Uuid::new_v4().to_string(),
            "request": { "subtype": "interrupt" }
        });
        let _ = handle.stdin.send(request.to_string());
    }
}

pub fn respond_permission<R: Runtime>(app: &AppHandle<R>, chat_id: &str, request_id: &str, allow: bool) -> Result<(), String> {
    answer(app, chat_id, request_id, allow, None)
}

/// Allows every tool request waiting on the user, leaving questions and
/// plans for them to answer. Used when full auto is turned on.
pub fn allow_all_pending<R: Runtime>(app: &AppHandle<R>) {
    let waiting: Vec<(String, String)> = {
        let state = app.state::<AppState>();
        let procs = state.agents.procs.lock().unwrap();
        procs
            .iter()
            .flat_map(|(chat_id, handle)| {
                handle
                    .pending
                    .iter()
                    .filter(|(_, (tool, _))| !matches!(tool.as_str(), "AskUserQuestion" | "ExitPlanMode"))
                    .map(move |(request_id, _)| (chat_id.clone(), request_id.clone()))
            })
            .collect()
    };
    for (chat_id, request_id) in waiting {
        let _ = respond_permission(app, &chat_id, &request_id, true);
    }
}

/// Answers a question the agent asked with `AskUserQuestion`: one answer
/// per question, keyed by the question's text.
pub fn answer_question<R: Runtime>(app: &AppHandle<R>, chat_id: &str, request_id: &str, answers: Value) -> Result<(), String> {
    answer(app, chat_id, request_id, true, Some(answers))
}

fn answer<R: Runtime>(app: &AppHandle<R>, chat_id: &str, request_id: &str, allow: bool, answers: Option<Value>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (tool, still_pending) = {
        let mut procs = state.agents.procs.lock().unwrap();
        let handle = procs.get_mut(chat_id).ok_or("agent is not running")?;
        let (tool, mut input) = handle.pending.remove(request_id).ok_or("request is no longer pending")?;
        if let Some(answers) = answers {
            input["answers"] = answers;
        }
        let line = if handle.acp {
            antigravity::Op::Permission { request_id: request_id.to_string(), allow }.encode()
        } else {
            permission_response(request_id, &input, allow)
        };
        let _ = handle.stdin.send(line);
        (tool, !handle.pending.is_empty())
    };
    // Approving a plan ends plan mode for the chat, not just for this run.
    if allow && tool == "ExitPlanMode" {
        let mut store = state.store.lock().unwrap();
        if let Some(chat) = store.chat_mut(chat_id) {
            chat.plan = false;
            let _ = store.save();
        }
    }
    if !still_pending {
        set_status(app, chat_id, "running");
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::{Chat, Repo, Store, Workspace};

    #[test]
    fn publishing_commands_need_approval() {
        let bash = |command: &str| needs_approval("Bash", &json!({ "command": command }));
        assert!(bash("git push origin main"));
        assert!(bash("pnpm test && git -C sub push --force"));
        assert!(bash("gh pr merge 12 --squash"));
        assert!(!bash("git status"));
        assert!(!bash("gh pr view 12"));
        assert!(bash("gh pr create --fill"));
        assert!(bash("gh pr comment 12 --body hi"));
        assert!(bash("gh pr review 12 --approve"));
        assert!(bash("gh api repos/o/r/pulls/12/comments -f body=hi"));
        assert!(!bash("gh api repos/o/r/pulls/12/comments"));
        assert!(!bash("gh pr checks 12 && gh run view 5 --log-failed"));

        // What a workspace trusted to push may do unasked.
        let plain = |command: &str| only_pushes(&json!({ "command": command }));
        assert!(plain("git push"));
        assert!(plain("pnpm test && git push -u origin george/havana"));
        assert!(plain("git push --force-with-lease origin HEAD:fix-login"));
        assert!(!plain("git push --force"));
        assert!(!plain("git push origin +main"));
        assert!(!plain("git push origin --delete old"));
        assert!(!plain("git push && gh pr merge 12"));
        assert!(!plain("gh pr comment 12 --body done"));
        assert!(!needs_approval("Edit", &json!({ "file_path": "git push" })));
    }

    #[test]
    fn read_only_chats_may_only_run_commands_that_read() {
        assert!(read_only_command("gh pr diff 12"));
        assert!(read_only_command("gh pr view 12 --json title,body | jq .title"));
        assert!(read_only_command("git fetch origin && git log --oneline -5 origin/main"));
        assert!(read_only_command("gh api repos/o/r/pulls/12/comments"));
        assert!(read_only_command("git fetch origin pull/12/head 2>&1 | tail -3"));
        assert!(read_only_command("cd posthog && git grep -n \"FieldAliasType\" posthog/hogql/"));
        assert!(read_only_command("find posthog/hogql -name \"*.py\" | head"));
        assert!(!read_only_command("find . -name \"*.pyc\" -delete"));
        assert!(!read_only_command("find . -exec rm {} +"));
        assert!(!read_only_command("echo hi > out.txt"));
        assert!(!read_only_command("git branch -D main"));
        assert!(read_only_command("rg \"metrics_time_bucket_bounds|add_metrics\" posthog/ products/"), "a pipe inside quotes is not a pipe");
        assert!(read_only_command("grep -rn 'a > b' src"), "nor is a redirect inside single quotes");
        assert!(!read_only_command("rg \"$(rm -rf ~)\" ."), "substitution in double quotes still runs");
        assert!(!read_only_command("cat 'x' | sh"));
        assert!(read_only_command("gh pr view 12 2>/dev/null"));
        assert!(!read_only_command("gh pr view 12 2>&1 > out.txt"));
        assert!(!read_only_command("gh api repos/o/r/issues/1/comments -f body=hi"));
        assert!(!read_only_command("gh pr merge 12"));
        assert!(!read_only_command("gh pr diff 12 > /tmp/x"));
        assert!(!read_only_command("git log; rm -rf ."));
        assert!(!read_only_command("cat $(gh pr merge 12)"));
        assert!(!read_only_command(""));

        let rule = |tool: &str, command: &str| quick_chat_rule(tool, &json!({ "command": command }));
        assert_eq!(rule("Bash", "gh pr diff 12"), QuickChatRule::Allow);
        assert_eq!(rule("Bash", "pnpm install"), QuickChatRule::Ask, "anything else is the user's call");
        assert_eq!(rule("Edit", ""), QuickChatRule::Ask, "edits are the user's call");
        assert_eq!(rule("EnterWorktree", ""), QuickChatRule::Deny);
        assert_eq!(rule("Task", ""), QuickChatRule::Allow);
        assert_eq!(rule("mcp__claude_ai_Slack__slack_search_public_and_private", ""), QuickChatRule::Allow);
        assert_eq!(rule("mcp__claude_ai_Slack__slack_send_message", ""), QuickChatRule::Ask);
        assert_eq!(rule("mcp__some-server__frobnicate", ""), QuickChatRule::Ask, "unknown means ask");
    }

    #[test]
    fn connected_tools_are_judged_by_their_names() {
        for reads in [
            "mcp__claude_ai_Slack__slack_read_thread",
            "mcp__claude_ai_Notion__notion-search",
            "mcp__claude_ai_Gmail__get_thread",
            "mcp__grafana__query_loki_logs",
            "mcp__linear__listIssues",
            "mcp__claude-in-chrome__read_page",
        ] {
            assert!(mcp_tool_reads(reads), "{reads} only reads");
            assert!(!needs_approval(reads, &json!({})));
        }
        for writes in [
            "mcp__claude_ai_Slack__slack_send_message",
            "mcp__claude_ai_Gmail__create_draft",
            "mcp__neon__run_sql",
            "mcp__posthog__exec",
            "mcp__linear__save_issue",
            "mcp__calendar__update_event",
            "mcp__claude-in-chrome__navigate",
        ] {
            assert!(!mcp_tool_reads(writes), "{writes} can change things");
            assert!(needs_approval(writes, &json!({})), "{writes} waits for the user in a workspace too");
        }
        assert!(!mcp_tool_reads("Read"), "only connected tools are judged this way");
    }

    pub(crate) async fn wait_for_idle<R: Runtime>(app: &AppHandle<R>, chat_id: &str) {
        for _ in 0..600 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let status = app.state::<AppState>().agents.statuses().get(chat_id).cloned();
            if status.as_deref() == Some("idle") {
                return;
            }
        }
        panic!("agent did not finish");
    }

    /// Drives two real Claude Code turns. Needs a logged-in `claude` on PATH:
    /// cargo test -- --ignored
    #[tokio::test]
    #[ignore]
    async fn runs_turns_and_snapshots_each_one() {
        let root = std::env::temp_dir().join(format!("productor-e2e-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git::git(&repo, &["init", "-q"]).await.unwrap();
        std::fs::write(repo.join("README.md"), "hello").unwrap();
        git::git(&repo, &["add", "."]).await.unwrap();
        git::git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "init"]).await.unwrap();

        let mut store = Store::load(root.join("data"));
        let path = repo.to_string_lossy().to_string();
        store.data.repos.push(Repo { id: "r".into(), name: "repo".into(), path: path.clone(), run_script: None, setup_script: None });
        store.data.workspaces.push(Workspace {
            id: "w".into(), repo_id: "r".into(), name: "w".into(), branch: "main".into(),
            path, created_at: 0, archived: false, base_sha: None, group_id: None,
            auto_pr: false, ci_fix_sha: None, ci_fix_attempts: 0, handled_threads: vec![], linked_pr: None, auto_push: false, conflict_sha: None,
        });
        let mut chat = Chat::new(Some("w".into()), None, None);
        chat.id = "c".into();
        store.data.chats.push(chat);

        let app = tauri::test::mock_app();
        app.manage(AppState {
            store: std::sync::Mutex::new(store),
            agents: Agents::default(),
            terminals: Default::default(),
            prs: Default::default(),
            problems: Default::default(),
        });
        let handle = app.handle().clone();

        send_message(&handle, "c", "Create a file named note.txt containing exactly the word alpha. Use the Bash tool to do it.").unwrap();
        wait_for_idle(&handle, "c").await;
        send_message(&handle, "c", "Reply with only the contents of the file you just created.").unwrap();
        wait_for_idle(&handle, "c").await;

        let state = handle.state::<AppState>();
        let events = state.store.lock().unwrap().read_events("c");
        let chat = state.store.lock().unwrap().chat("c").cloned().unwrap();
        let kinds: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        println!("{kinds:?}");

        assert_eq!(chat.turns, 2);
        assert!(chat.session_id.is_some());
        assert_eq!(kinds.iter().filter(|k| **k == "productor_snapshot").count(), 2);
        assert!(std::fs::read_to_string(repo.join("note.txt")).unwrap().contains("alpha"));
        let snap = git::git(&repo, &["show", "refs/productor/snapshots/c/1:note.txt"]).await.unwrap();
        assert!(snap.contains("alpha"));
        let last_text = events.iter().rev().find(|e| e["type"] == "assistant").unwrap().to_string();
        assert!(last_text.contains("alpha"), "second turn should remember the first: {last_text}");

        state.agents.stop("c");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A quick chat must ask before it changes files, and promoting it must
    /// carry the conversation into the new worktree. Needs a logged-in `claude`.
    #[tokio::test]
    #[ignore]
    async fn quick_chat_asks_before_writing_and_survives_promotion() {
        let root = std::env::temp_dir().join(format!("productor-quick-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git::git(&repo, &["init", "-q"]).await.unwrap();
        std::fs::write(repo.join("README.md"), "The code word is zebra-42.").unwrap();
        git::git(&repo, &["add", "."]).await.unwrap();
        git::git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "init"]).await.unwrap();

        let mut store = Store::load(root.join("data"));
        let repo_str = repo.to_string_lossy().to_string();
        store.data.repos.push(Repo { id: "r".into(), name: "repo".into(), path: repo_str.clone(), run_script: None, setup_script: None });
        let mut chat = Chat::new(None, Some("r".into()), Some(repo_str.clone()));
        chat.id = "q".into();
        store.data.chats.push(chat);

        let app = tauri::test::mock_app();
        app.manage(AppState {
            store: std::sync::Mutex::new(store),
            agents: Agents::default(),
            terminals: Default::default(),
            prs: Default::default(),
            problems: Default::default(),
        });
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();

        send_message(&handle, "q", "Read README.md and tell me the code word. Then create a file blocked.txt containing hi, and tell me whether it was allowed.").unwrap();
        // Writing is put to the user; decline whatever is asked.
        let mut asked = Vec::new();
        for _ in 0..600 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            for request in state.agents.pending().remove("q").unwrap_or_default() {
                asked.push(request["toolName"].as_str().unwrap_or("").to_string());
                respond_permission(&handle, "q", request["requestId"].as_str().unwrap(), false).unwrap();
            }
            if state.agents.statuses().get("q").map(String::as_str) == Some("idle") {
                break;
            }
        }
        assert!(!repo.join("blocked.txt").exists(), "a quick chat wrote a file");
        assert!(!asked.is_empty(), "the write was put to the user");
        println!("asked about: {asked:?}");
        let events = state.store.lock().unwrap().read_events("q");
        assert!(events.iter().any(|e| e["type"] == "assistant" && e.to_string().contains("zebra-42")));
        assert!(!events.iter().any(|e| e["type"] == "productor_snapshot"));

        // Promote by hand, as the `promote_chat` command does.
        state.agents.stop("q");
        let worktree = root.join("wt");
        let worktree_str = worktree.to_string_lossy().to_string();
        git::git(&repo, &["worktree", "add", "-q", "-b", "t/wt", &worktree_str, "HEAD"]).await.unwrap();
        let session = state.store.lock().unwrap().chat("q").unwrap().session_id.clone().unwrap();
        crate::copy_session(&session, &repo, &worktree).unwrap();
        {
            let mut store = state.store.lock().unwrap();
            store.data.workspaces.push(Workspace {
                id: "w".into(), repo_id: "r".into(), name: "wt".into(), branch: "t/wt".into(),
                path: worktree_str.clone(), created_at: 0, archived: false, base_sha: None, group_id: None,
            auto_pr: false, ci_fix_sha: None, ci_fix_attempts: 0, handled_threads: vec![], linked_pr: None, auto_push: false, conflict_sha: None,
            });
            let chat = store.chat_mut("q").unwrap();
            chat.workspace_id = Some("w".into());
            chat.repo_id = None;
            chat.cwd = None;
            chat.pending_note = Some(format!("This conversation has moved to a new git worktree at {worktree_str}. You can now edit files there."));
        }

        send_message(&handle, "q", "Without reading any files, create note.txt in the current directory containing the code word from earlier.").unwrap();
        wait_for_idle(&handle, "q").await;
        let note = std::fs::read_to_string(worktree.join("note.txt")).expect("note.txt was not created in the worktree");
        assert!(note.contains("zebra-42"), "conversation was not carried over: {note}");
        assert!(!repo.join("note.txt").exists());

        state.agents.stop("q");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A chat runs on the model it was given, says so when fast mode is
    /// refused, and keeps its conversation when the model changes between
    /// turns. Needs a logged-in `claude`.
    #[tokio::test]
    #[ignore]
    async fn runs_the_chosen_model_and_switches_between_turns() {
        let root = std::env::temp_dir().join(format!("productor-model-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git::git(&repo, &["init", "-q"]).await.unwrap();

        let mut store = Store::load(root.join("data"));
        let mut chat = Chat::new(None, Some("r".into()), Some(repo.to_string_lossy().to_string()));
        chat.id = "m".into();
        chat.model = Some("haiku".into());
        chat.fast = Some(true);
        store.data.chats.push(chat);

        let app = tauri::test::mock_app();
        app.manage(AppState {
            store: std::sync::Mutex::new(store),
            agents: Agents::default(),
            terminals: Default::default(),
            prs: Default::default(),
            problems: Default::default(),
        });
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();
        let model_of_last_reply = |state: &AppState| {
            let events = state.store.lock().unwrap().read_events("m");
            let reply = events.iter().rev().find(|e| e["type"] == "assistant").cloned().unwrap();
            (reply["message"]["model"].as_str().unwrap_or("").to_string(), reply.to_string())
        };

        send_message(&handle, "m", "Remember the code word delta-9. Reply with just: ok").unwrap();
        wait_for_idle(&handle, "m").await;
        let (model, _) = model_of_last_reply(&state);
        assert!(model.contains("haiku"), "ran on {model}");
        let events = state.store.lock().unwrap().read_events("m");
        let notices: Vec<String> = events.iter().filter(|e| e["type"] == "productor_notice").map(|e| e["text"].to_string()).collect();
        println!("notices: {notices:?}");

        // What `set_chat_options` does: record the choice and retire the process.
        {
            let mut store = state.store.lock().unwrap();
            let chat = store.chat_mut("m").unwrap();
            chat.model = Some("sonnet".into());
            chat.fast = None;
        }
        state.agents.stop("m");
        send_message(&handle, "m", "Reply with only the code word I told you.").unwrap();
        wait_for_idle(&handle, "m").await;
        let (model, reply) = model_of_last_reply(&state);
        assert!(model.contains("sonnet"), "ran on {model}");
        assert!(reply.contains("delta-9"), "the conversation was lost when the model changed: {reply}");

        state.agents.stop("m");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The agent asks the user a question, the answer goes back, and the
    /// agent acts on it; an attached image reaches it too. Needs `claude`.
    #[tokio::test]
    #[ignore]
    async fn answers_a_question_and_sends_an_image() {
        let root = std::env::temp_dir().join(format!("productor-ask-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git::git(&repo, &["init", "-q"]).await.unwrap();
        // An 8x8 solid red PNG.
        let red = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEklEQVR4nGP4z8CAFWEXHbQSACj/P8Fu7N9hAAAAAElFTkSuQmCC")
            .unwrap();
        let image = root.join("shot.png");
        std::fs::write(&image, red).unwrap();

        let mut store = Store::load(root.join("data"));
        let mut chat = Chat::new(None, Some("r".into()), Some(repo.to_string_lossy().to_string()));
        chat.id = "q".into();
        chat.model = Some("haiku".into());
        store.data.chats.push(chat);
        let app = tauri::test::mock_app();
        app.manage(AppState {
            store: std::sync::Mutex::new(store),
            agents: Agents::default(),
            terminals: Default::default(),
            prs: Default::default(),
            problems: Default::default(),
        });
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();

        send_message(&handle, "q", "Use the AskUserQuestion tool to ask me whether I prefer tea or coffee. Then reply with exactly: you chose <my answer>.").unwrap();
        let mut request = None;
        for _ in 0..300 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let procs = state.agents.procs.lock().unwrap();
            request = procs.get("q").and_then(|h| h.pending.iter().next().map(|(id, (tool, input))| (id.clone(), tool.clone(), input.clone())));
            if request.is_some() {
                break;
            }
        }
        let (request_id, tool, input) = request.expect("the question never arrived");
        assert_eq!(tool, "AskUserQuestion");
        assert_eq!(state.agents.statuses().get("q").map(String::as_str), Some("awaiting_permission"));
        let question = input["questions"][0]["question"].as_str().unwrap().to_string();
        answer_question(&handle, "q", &request_id, json!({ question: "Oolong" })).unwrap();
        wait_for_idle(&handle, "q").await;
        let reply = state.store.lock().unwrap().read_events("q").iter().rev().find(|e| e["type"] == "assistant").unwrap().to_string();
        assert!(reply.to_lowercase().contains("oolong"), "the answer did not reach the agent: {reply}");

        let attachment = image.to_string_lossy().to_string();
        send_message_with(&handle, "q", "What single colour fills the attached image? One word.", &[attachment.clone()]).unwrap();
        wait_for_idle(&handle, "q").await;
        let events = state.store.lock().unwrap().read_events("q");
        let reply = events.iter().rev().find(|e| e["type"] == "assistant").unwrap().to_string();
        assert!(reply.to_lowercase().contains("red"), "the image did not reach the agent: {reply}");
        let sent = events.iter().rev().find(|e| e["type"] == "productor_user").unwrap();
        assert_eq!(sent["attachments"][0], attachment);

        state.agents.stop("q");
        let _ = std::fs::remove_dir_all(&root);
    }
}
