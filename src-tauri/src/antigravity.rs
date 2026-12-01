//! Runs Antigravity chats: Google's agent, with the models the user's
//! Google AI plan includes (Gemini, and others Antigravity offers).
//!
//! Each chat keeps one `agy acp` process, Antigravity's official Agent
//! Client Protocol server, signed in through Antigravity's own login. ACP is
//! JSON-RPC over stdio: the app opens a session, sends each message as a
//! `session/prompt`, and is told what the agent does through
//! `session/update` notifications until the prompt's answer ends the turn.
//! Those updates are translated into the shape Claude Code emits, so
//! transcripts look alike whichever agent wrote them, and tool requests go
//! through the same rules as Claude's: quick chats ask before changing
//! anything, workspaces ask before anything that reaches other people.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::agent::{self, emit_event, finish_turn, notice, record, set_status, AgentHandle, QuickChatRule};
use crate::{now_ms, AppState};

/// Where the installer puts `agy`, for when the login shell's PATH lacks it.
fn binary() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let installed = format!("{home}/.local/bin/agy");
    if Path::new(&installed).exists() { installed } else { "agy".into() }
}

/// What the rest of the app asks of a running Antigravity chat, sent down
/// the handle's channel as JSON.
pub enum Op {
    /// Content blocks for the next `session/prompt`.
    Prompt(Vec<Value>),
    /// The user's answer to a tool request.
    Permission { request_id: String, allow: bool },
    /// Stop the current turn.
    Cancel,
}

impl Op {
    pub fn encode(&self) -> String {
        match self {
            Op::Prompt(blocks) => json!({ "op": "prompt", "content": blocks }),
            Op::Permission { request_id, allow } => json!({ "op": "permission", "requestId": request_id, "allow": allow }),
            Op::Cancel => json!({ "op": "cancel" }),
        }
        .to_string()
    }
}

/// What an outstanding request to the agent was for.
enum Waiting {
    Initialize,
    NewSession,
    Resume,
    SetModel,
    SetMode,
    Prompt,
}

/// A tool request from the agent waiting on the user.
struct Asked {
    rpc_id: Value,
    allow: String,
    deny: String,
}

struct Session {
    chat_id: String,
    cwd: PathBuf,
    quick: bool,
    model: Option<String>,
    plan: bool,
    resume: Option<String>,
    system_prompt: String,
    mcp: Option<(String, Vec<String>)>,

    next_id: u64,
    waiting: HashMap<u64, Waiting>,
    session_id: Option<String>,
    ready: bool,
    queue: VecDeque<Vec<Value>>,
    in_turn: bool,
    turn_started: Instant,
    /// Reply text and thinking streamed since the last thing recorded.
    text: String,
    thought: String,
    /// Tool calls already put in the transcript, and those finished.
    announced: HashSet<String>,
    finished: HashSet<String>,
    asked: HashMap<String, Asked>,
    /// How full the context is, as the agent last said.
    context: (u64, u64),
    /// An action was declined and the agent has said nothing since.
    /// Antigravity ends its turn when that happens, without a word.
    declined: bool,
    /// How many times since the user's last message the agent has been told
    /// to carry on after a declined action.
    carried_on: u32,
}

/// What the agent is told after an action is declined, since Antigravity
/// stops where Claude would carry on without it.
const CARRY_ON: &str = "The user declined that action. Carry on with the task without it, and do not try it again.";
/// After this many in a row, the decision is left to the user.
const CARRY_ON_LIMIT: u32 = 3;

/// Starts the `agy acp` process for a chat. Returns the channel that takes
/// `Op`s.
pub fn start<R: Runtime>(app: &AppHandle<R>, chat_id: &str) -> Result<mpsc::UnboundedSender<String>, String> {
    let runtime = tauri::async_runtime::handle();
    let _entered = runtime.inner().enter();
    let state = app.state::<AppState>();
    let (cwd, resume, quick, model, plan, standing, voice) = {
        let store = state.store.lock().unwrap();
        let chat = store.chat(chat_id).ok_or("chat not found")?;
        let cwd = match &chat.workspace_id {
            Some(id) => store.workspace(id).ok_or("workspace not found")?.path.clone(),
            None => chat.cwd.clone().ok_or("chat has no directory")?,
        };
        (
            PathBuf::from(cwd),
            chat.session_id.clone(),
            chat.workspace_id.is_none(),
            chat.model.clone(),
            chat.plan,
            crate::reviews::standing_prompt(&store.data.settings),
            store.data.settings.voice.clone(),
        )
    };
    let mut system_prompt = format!("{}\n\n{standing}", crate::history::PROMPT);
    if let Some(videos) = crate::videos::prompt(chat_id) {
        system_prompt = format!("{system_prompt}\n\n{videos}");
    }
    if quick {
        system_prompt = format!("{}\n\n{system_prompt}", agent::QUICK_CHAT_PROMPT);
    }

    let mut cmd = Command::new(binary());
    cmd.arg("acp")
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !voice.trim().is_empty() {
        cmd.env("PRODUCTOR_VOICE", voice.trim());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start Antigravity ({e}). Install it from antigravity.google and sign in by running `agy` once."))?;
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();

    let (ops_tx, mut ops_rx) = mpsc::unbounded_channel::<String>();
    let (kill_tx, kill_rx) = oneshot::channel::<()>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();

    tauri::async_runtime::spawn(async move {
        while let Some(message) = out_rx.recv().await {
            let line = format!("{message}\n");
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let stderr_task = tauri::async_runtime::spawn(async move {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let mut session = Session {
        chat_id: chat_id.to_string(),
        cwd,
        quick,
        model,
        plan,
        resume,
        system_prompt,
        mcp: crate::history::server_command(app, chat_id),
        next_id: 0,
        waiting: HashMap::new(),
        session_id: None,
        ready: false,
        queue: VecDeque::new(),
        in_turn: false,
        turn_started: Instant::now(),
        text: String::new(),
        thought: String::new(),
        announced: HashSet::new(),
        finished: HashSet::new(),
        asked: HashMap::new(),
        context: (0, 0),
        declined: false,
        carried_on: 0,
    };

    let generation = uuid::Uuid::new_v4().to_string();
    let task_generation = generation.clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let app = app_handle;
        session.request(&out_tx, "initialize", initialize_params(), Waiting::Initialize);
        let mut lines = BufReader::new(stdout).lines();
        let mut kill_rx = kill_rx;
        let killed = loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if let Ok(message) = serde_json::from_str::<Value>(&line) {
                            session.on_message(&app, &out_tx, message).await;
                        }
                    }
                    _ => break false,
                },
                op = ops_rx.recv() => match op {
                    Some(op) => session.on_op(&app, &out_tx, &op),
                    None => break true,
                },
                _ = &mut kill_rx => break true,
            }
        };
        if killed {
            let _ = child.kill().await;
        }
        let exit = child.wait().await.ok();

        let state = app.state::<AppState>();
        {
            let mut procs = state.agents.procs.lock().unwrap();
            match procs.get(&session.chat_id) {
                Some(handle) if handle.generation != task_generation => return,
                _ => {
                    procs.remove(&session.chat_id);
                }
            }
        }
        let was_busy = agent::is_busy(&app, &session.chat_id);
        if was_busy && !killed {
            let stderr = stderr_task.await.unwrap_or_default();
            let tail: String = stderr.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            let code = exit.and_then(|s| s.code()).map_or("unknown".to_string(), |c| c.to_string());
            record(&app, &session.chat_id, &json!({
                "type": "productor_error",
                "message": format!("Antigravity exited unexpectedly (code {code}).\n{tail}").trim(),
                "ts": now_ms(),
            }));
        }
        set_status(&app, &session.chat_id, "idle");
    });

    state.agents.procs.lock().unwrap().insert(
        chat_id.to_string(),
        AgentHandle {
            pid,
            generation,
            stdin: ops_tx.clone(),
            kill: Some(kill_tx),
            pending: HashMap::new(),
            last_used: Instant::now(),
            background: Vec::new(),
            one_shot: false,
            acp: true,
        },
    );
    Ok(ops_tx)
}

fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        // Antigravity reads and writes files and runs commands itself.
        "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
        "clientInfo": { "name": "productor", "title": "Productor", "version": env!("CARGO_PKG_VERSION") },
    })
}

impl Session {
    fn request(&mut self, out: &mpsc::UnboundedSender<Value>, method: &str, params: Value, purpose: Waiting) {
        self.next_id += 1;
        self.waiting.insert(self.next_id, purpose);
        let _ = out.send(json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params }));
    }

    fn mcp_servers(&self) -> Value {
        match &self.mcp {
            Some((command, args)) => json!([{ "name": "productor", "command": command, "args": args, "env": [] }]),
            None => json!([]),
        }
    }

    fn new_session(&mut self, out: &mpsc::UnboundedSender<Value>) {
        let params = json!({
            "cwd": self.cwd,
            "mcpServers": self.mcp_servers(),
            "_meta": { "antigravity": { "systemPrompt": { "append": self.system_prompt } } },
        });
        self.request(out, "session/new", params, Waiting::NewSession);
    }

    fn on_op<R: Runtime>(&mut self, app: &AppHandle<R>, out: &mpsc::UnboundedSender<Value>, op: &str) {
        let Ok(op) = serde_json::from_str::<Value>(op) else { return };
        match op["op"].as_str().unwrap_or("") {
            "prompt" => {
                self.carried_on = 0;
                self.queue.push_back(op["content"].as_array().cloned().unwrap_or_default());
                self.next_prompt(out);
            }
            "permission" => {
                let id = op["requestId"].as_str().unwrap_or("");
                if let Some(asked) = self.asked.remove(id) {
                    self.declined |= op["allow"] != true;
                    let option = if op["allow"] == true { asked.allow } else { asked.deny };
                    answer_permission(out, &asked.rpc_id, Some(&option));
                }
            }
            "cancel" => {
                for (_, asked) in self.asked.drain() {
                    answer_permission(out, &asked.rpc_id, None);
                }
                // Messages sent during the turn go with it.
                self.queue.clear();
                if let Some(session_id) = &self.session_id {
                    let _ = out.send(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session_id } }));
                } else {
                    set_status(app, &self.chat_id, "idle");
                }
            }
            _ => {}
        }
    }

    fn next_prompt(&mut self, out: &mpsc::UnboundedSender<Value>) {
        if !self.ready || self.in_turn {
            return;
        }
        let Some(content) = self.queue.pop_front() else { return };
        let Some(session_id) = self.session_id.clone() else { return };
        self.in_turn = true;
        self.turn_started = Instant::now();
        self.request(out, "session/prompt", json!({ "sessionId": session_id, "prompt": content }), Waiting::Prompt);
    }

    async fn on_message<R: Runtime>(&mut self, app: &AppHandle<R>, out: &mpsc::UnboundedSender<Value>, message: Value) {
        // A request from the agent to the app.
        if let (Some(method), Some(id)) = (message["method"].as_str(), message.get("id")) {
            if method == "session/request_permission" {
                self.on_permission(app, out, id.clone(), &message["params"]);
            } else {
                let _ = out.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{method} is not supported") } }));
            }
            return;
        }
        if message["method"] == "session/update" {
            self.on_update(app, &message["params"]["update"]);
            return;
        }
        // An answer to one of the app's requests.
        let Some(id) = message["id"].as_u64() else { return };
        let Some(purpose) = self.waiting.remove(&id) else { return };
        let error = message.get("error").filter(|e| !e.is_null()).map(|e| e["message"].as_str().unwrap_or("unknown error").to_string());
        let result = &message["result"];
        match purpose {
            Waiting::Initialize => match error {
                Some(e) => self.fail_start(app, &format!("Antigravity would not start: {e}")),
                None => match self.resume.clone() {
                    Some(session_id) => {
                        let params = json!({ "sessionId": session_id, "cwd": self.cwd, "mcpServers": self.mcp_servers() });
                        self.request(out, "session/resume", params, Waiting::Resume);
                    }
                    None => self.new_session(out),
                },
            },
            Waiting::Resume => match error {
                Some(_) => {
                    notice(app, &self.chat_id, "The earlier Antigravity conversation could not be picked up, so it starts fresh here.");
                    self.resume = None;
                    self.new_session(out);
                }
                None => {
                    self.session_id = self.resume.clone();
                    self.configure(app, out);
                }
            },
            Waiting::NewSession => match (error, result["sessionId"].as_str()) {
                (None, Some(session_id)) => {
                    self.session_id = Some(session_id.to_string());
                    let state = app.state::<AppState>();
                    let mut store = state.store.lock().unwrap();
                    if let Some(chat) = store.chat_mut(&self.chat_id) {
                        chat.session_id = Some(session_id.to_string());
                        let _ = store.save();
                    }
                    drop(store);
                    self.configure(app, out);
                }
                (error, _) => {
                    let why = error.unwrap_or_else(|| "no session came back".into());
                    let hint = if why.to_lowercase().contains("auth") { " Sign in by running `agy` in a terminal." } else { "" };
                    self.fail_start(app, &format!("Antigravity could not start a conversation: {why}.{hint}"));
                }
            },
            Waiting::SetModel => {
                if let Some(e) = error {
                    notice(app, &self.chat_id, &format!("Antigravity would not switch to that model ({e}), so it uses its default."));
                }
            }
            Waiting::SetMode => {}
            Waiting::Prompt => {
                self.in_turn = false;
                self.flush(app);
                let stopped = result["stopReason"] == "cancelled";
                if std::mem::take(&mut self.declined) && error.is_none() && !stopped {
                    if self.carried_on < CARRY_ON_LIMIT {
                        // Picked up straight after this turn ends, ahead of
                        // anything the user has queued.
                        self.carried_on += 1;
                        self.queue.push_front(vec![json!({ "type": "text", "text": CARRY_ON })]);
                        notice(app, &self.chat_id, "Declined. Antigravity was asked to carry on without it.");
                    } else {
                        notice(app, &self.chat_id, "Antigravity stops its turn when an action is declined. Tell it what to do instead.");
                    }
                }
                let result_event = turn_result(result, error.as_deref(), self.turn_started.elapsed().as_millis() as u64, self.context);
                if let Some(e) = &error {
                    record(app, &self.chat_id, &json!({ "type": "productor_error", "message": format!("Antigravity: {e}"), "ts": now_ms() }));
                }
                self.announced.clear();
                self.finished.clear();
                finish_turn(app, &self.chat_id, &self.cwd, self.quick, &result_event).await;
                if !self.queue.is_empty() {
                    set_status(app, &self.chat_id, "running");
                    self.next_prompt(out);
                }
            }
        }
    }

    /// Sets the chosen model and mode on a session that has just opened,
    /// then sends whatever was waiting for it.
    fn configure<R: Runtime>(&mut self, _app: &AppHandle<R>, out: &mpsc::UnboundedSender<Value>) {
        let session_id = self.session_id.clone().unwrap_or_default();
        if let Some(model) = self.model.clone() {
            self.request(out, "session/set_model", json!({ "sessionId": session_id, "modelId": model }), Waiting::SetModel);
        }
        // Permissions are decided here, by Productor's own rules, so the
        // agent is left asking about edits and commands.
        let mode = if self.plan { "plan" } else { "default" };
        self.request(out, "session/set_mode", json!({ "sessionId": session_id, "modeId": mode }), Waiting::SetMode);
        self.ready = true;
        self.next_prompt(out);
    }

    fn fail_start<R: Runtime>(&mut self, app: &AppHandle<R>, message: &str) {
        record(app, &self.chat_id, &json!({ "type": "productor_error", "message": message, "ts": now_ms() }));
        self.queue.clear();
        set_status(app, &self.chat_id, "idle");
    }

    fn on_update<R: Runtime>(&mut self, app: &AppHandle<R>, update: &Value) {
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                let text = update["content"]["text"].as_str().unwrap_or("");
                if text.is_empty() {
                    return;
                }
                if self.text.is_empty() {
                    self.flush_thought(app);
                    emit_event(app, &self.chat_id, &json!({ "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "message_start" } }));
                }
                self.text.push_str(text);
                emit_event(app, &self.chat_id, &json!({
                    "type": "stream_event",
                    "parent_tool_use_id": null,
                    "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } },
                }));
            }
            "agent_thought_chunk" => {
                if !self.text.is_empty() {
                    self.flush_text(app);
                }
                self.thought.push_str(update["content"]["text"].as_str().unwrap_or(""));
            }
            "tool_call" | "tool_call_update" => self.on_tool(app, update),
            "usage_update" => {
                self.context = (update["used"].as_u64().unwrap_or(0), update["size"].as_u64().unwrap_or(0));
            }
            "available_commands_update" => {
                let commands: Vec<Value> = update["availableCommands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| json!({ "name": c["name"], "description": c["description"] }))
                    .collect();
                let _ = app.emit("agent-commands", json!({ "chatId": self.chat_id, "commands": commands }));
            }
            _ => {}
        }
    }

    fn on_tool<R: Runtime>(&mut self, app: &AppHandle<R>, update: &Value) {
        let Some(id) = update["toolCallId"].as_str().map(String::from) else { return };
        if !self.announced.contains(&id) {
            self.flush(app);
            let (name, input) = tool_for(update);
            record(app, &self.chat_id, &assistant(json!({ "type": "tool_use", "id": id, "name": name, "input": input })));
            self.announced.insert(id.clone());
        }
        let status = update["status"].as_str().unwrap_or("");
        if matches!(status, "completed" | "failed") && self.finished.insert(id.clone()) {
            record(app, &self.chat_id, &tool_result(&id, &tool_output(update), status == "failed"));
        }
    }

    fn on_permission<R: Runtime>(&mut self, app: &AppHandle<R>, out: &mpsc::UnboundedSender<Value>, rpc_id: Value, params: &Value) {
        let call = &params["toolCall"];
        let (tool, input) = tool_for(call);
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let pick = |prefix: &str| {
            options
                .iter()
                .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(prefix)))
                .and_then(|o| o["optionId"].as_str())
                .map(String::from)
        };
        let (Some(allow), Some(deny)) = (pick("allow_once").or_else(|| pick("allow")), pick("reject_once").or_else(|| pick("reject"))) else {
            answer_permission(out, &rpc_id, None);
            return;
        };
        let state = app.state::<AppState>();
        let (trusted_to_push, full_auto) = {
            let store = state.store.lock().unwrap();
            let trusted = store
                .chat(&self.chat_id)
                .and_then(|c| c.workspace_id.as_deref())
                .and_then(|id| store.workspace(id))
                .is_some_and(|w| w.auto_push);
            (trusted, store.data.settings.full_auto)
        };
        let rule = if full_auto {
            QuickChatRule::Allow
        } else if self.quick {
            agent::quick_chat_rule(&tool, &input)
        } else if agent::needs_approval(&tool, &input) && !(trusted_to_push && agent::only_pushes(&input)) {
            QuickChatRule::Ask
        } else {
            QuickChatRule::Allow
        };
        match rule {
            QuickChatRule::Allow => answer_permission(out, &rpc_id, Some(&allow)),
            QuickChatRule::Deny => {
                self.declined = true;
                answer_permission(out, &rpc_id, Some(&deny));
            }
            QuickChatRule::Ask => {
                let request_id = uuid::Uuid::new_v4().to_string();
                self.asked.insert(request_id.clone(), Asked { rpc_id, allow, deny });
                if let Some(handle) = state.agents.procs.lock().unwrap().get_mut(&self.chat_id) {
                    handle.pending.insert(request_id.clone(), (tool.clone(), input.clone()));
                }
                emit_event(app, &self.chat_id, &json!({
                    "type": "control_request",
                    "request_id": request_id,
                    "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input },
                }));
                set_status(app, &self.chat_id, "awaiting_permission");
            }
        }
    }

    fn flush<R: Runtime>(&mut self, app: &AppHandle<R>) {
        self.flush_thought(app);
        self.flush_text(app);
    }

    fn flush_text<R: Runtime>(&mut self, app: &AppHandle<R>) {
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            self.declined = false;
            record(app, &self.chat_id, &assistant(json!({ "type": "text", "text": text })));
        }
    }

    fn flush_thought<R: Runtime>(&mut self, app: &AppHandle<R>) {
        let thought = std::mem::take(&mut self.thought);
        if !thought.trim().is_empty() {
            record(app, &self.chat_id, &assistant(json!({ "type": "thinking", "thinking": thought })));
        }
    }
}

fn answer_permission(out: &mpsc::UnboundedSender<Value>, rpc_id: &Value, option: Option<&str>) {
    let outcome = match option {
        Some(option) => json!({ "outcome": "selected", "optionId": option }),
        None => json!({ "outcome": "cancelled" }),
    };
    let _ = out.send(json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": outcome } }));
}

fn assistant(content: Value) -> Value {
    json!({
        "type": "assistant",
        "uuid": uuid::Uuid::new_v4().to_string(),
        "parent_tool_use_id": null,
        "message": { "role": "assistant", "content": [content] },
    })
}

fn tool_result(id: &str, content: &str, is_error: bool) -> Value {
    json!({
        "type": "user",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error }] },
    })
}

/// A tool call as the Claude Code tool it amounts to, so the transcript
/// shows it the same way and the same approval rules apply.
fn tool_for(call: &Value) -> (String, Value) {
    let raw = if call["rawInput"].is_object() { &call["rawInput"] } else { &call["args"] };
    let text = |keys: &[&str]| keys.iter().find_map(|k| raw[*k].as_str()).unwrap_or("").to_string();
    let path = || {
        let named = text(&["Path", "path", "AbsolutePath", "TargetFile", "file_path", "FilePath"]);
        if named.is_empty() {
            call["locations"][0]["path"].as_str().unwrap_or("").to_string()
        } else {
            named
        }
    };
    let diff = call["content"].as_array().and_then(|c| c.iter().find(|b| b["type"] == "diff")).cloned();
    match call["kind"].as_str().unwrap_or("") {
        "read" => ("Read".into(), json!({ "file_path": path() })),
        "edit" => {
            let old = diff.as_ref().and_then(|d| d["oldText"].as_str()).map(String::from).unwrap_or_else(|| text(&["Target", "old_string"]));
            let new = diff.as_ref().and_then(|d| d["newText"].as_str()).map(String::from).unwrap_or_else(|| text(&["Replacement", "Content", "new_string"]));
            if old.is_empty() {
                ("Write".into(), json!({ "file_path": path(), "content": new }))
            } else {
                ("Edit".into(), json!({ "file_path": path(), "old_string": old, "new_string": new }))
            }
        }
        "execute" => ("Bash".into(), json!({ "command": text(&["CommandLine", "command", "Command"]), "description": text(&["toolSummary"]) })),
        "search" => ("Grep".into(), json!({ "pattern": text(&["Query", "Pattern", "pattern", "SearchPattern"]), "path": path(), "input": raw })),
        "fetch" => {
            let url = text(&["Url", "url", "URL"]);
            if url.is_empty() {
                ("WebSearch".into(), json!({ "query": text(&["Query", "query"]) }))
            } else {
                ("WebFetch".into(), json!({ "url": url }))
            }
        }
        "delete" => ("Delete".into(), json!({ "file_path": path() })),
        "move" => ("Move".into(), raw.clone()),
        "think" => ("Think".into(), json!({ "description": call["title"] })),
        _ => (call["name"].as_str().or(call["title"].as_str()).unwrap_or("Tool").to_string(), raw.clone()),
    }
}

/// What a finished tool call returned, as text.
fn tool_output(update: &Value) -> String {
    let from_content: Vec<String> = update["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str()? {
            "content" => block["content"]["text"].as_str().map(String::from),
            "diff" => Some(format!("Edited {}", block["path"].as_str().unwrap_or("a file"))),
            _ => None,
        })
        .collect();
    if !from_content.is_empty() {
        return from_content.join("\n");
    }
    let raw = &update["rawOutput"];
    if let Some(error) = update["error"]["message"].as_str().or(raw["error"].as_str()) {
        return error.to_string();
    }
    raw["output"].as_str().or(raw.as_str()).map(String::from).unwrap_or_else(|| if raw.is_null() { String::new() } else { raw.to_string() })
}

/// The end of a turn, as Claude Code reports one.
fn turn_result(result: &Value, error: Option<&str>, duration_ms: u64, context: (u64, u64)) -> Value {
    let usage = &result["usage"];
    let stop = result["stopReason"].as_str().unwrap_or("");
    let mut event = match (error, stop) {
        (Some(e), _) => json!({ "type": "result", "subtype": "error", "is_error": true, "result": e }),
        (None, "cancelled") => json!({ "type": "result", "subtype": "error_during_execution", "is_error": true }),
        (None, "refusal") => json!({ "type": "result", "subtype": "error", "is_error": true, "result": "The model declined to continue." }),
        _ => json!({ "type": "result", "subtype": "success", "is_error": false }),
    };
    event["duration_ms"] = json!(duration_ms);
    // What the context holds now, which the agent reports as it goes; the
    // turn's own token counts add up every call within it.
    if context.0 > 0 {
        event["usage"] = json!({ "input_tokens": context.0, "output_tokens": usage["outputTokens"] });
    }
    if context.1 > 0 {
        event["modelUsage"] = json!({ "antigravity": { "contextWindow": context.1 } });
    }
    event
}

/// The models the user's Antigravity account offers, as `agy models` lists
/// them: (id, name).
pub async fn models() -> Result<Vec<(String, String)>, String> {
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), Command::new(binary()).arg("models").output())
        .await
        .map_err(|_| "Antigravity took too long to list its models.".to_string())?
        .map_err(|e| format!("Could not run Antigravity: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once('\t')?;
            Some((id.trim().to_string(), name.trim().to_string()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_calls_become_the_tools_claude_has() {
        let edit = json!({
            "kind": "edit", "name": "edit_file", "title": "File notes.txt",
            "rawInput": { "Path": "/w/notes.txt", "Replacement": "hello\nworld", "Target": "hello" },
            "content": [{ "type": "diff", "path": "/w/notes.txt", "oldText": "hello", "newText": "hello\nworld" }],
        });
        assert_eq!(tool_for(&edit), ("Edit".into(), json!({ "file_path": "/w/notes.txt", "old_string": "hello", "new_string": "hello\nworld" })));
        let create = json!({ "kind": "edit", "rawInput": { "Path": "/w/new.txt" }, "content": [{ "type": "diff", "oldText": null, "newText": "hi" }] });
        assert_eq!(tool_for(&create).0, "Write");
        let run = json!({ "kind": "execute", "name": "run_command", "rawInput": { "CommandLine": "git push", "toolSummary": "Run shell command" } });
        let (name, input) = tool_for(&run);
        assert_eq!((name.as_str(), input["command"].as_str()), ("Bash", Some("git push")));
        assert!(agent::needs_approval(&name, &input), "a push still asks in a workspace");
        let read = json!({ "kind": "read", "locations": [{ "path": "/w/a.rs" }], "rawInput": {} });
        assert_eq!(tool_for(&read), ("Read".into(), json!({ "file_path": "/w/a.rs" })));
        assert!(matches!(agent::quick_chat_rule("Read", &json!({})), QuickChatRule::Allow));
        assert!(matches!(agent::quick_chat_rule(&tool_for(&edit).0, &json!({})), QuickChatRule::Ask), "quick chats ask before edits");
        let other = json!({ "kind": "other", "name": "browser_open", "rawInput": { "Url": "x" } });
        assert_eq!(tool_for(&other).0, "browser_open");
    }

    #[test]
    fn tool_output_is_read_from_content_or_raw_output() {
        let done = json!({ "content": [{ "type": "content", "content": { "type": "text", "text": "out.txt\n" } }], "rawOutput": { "output": "ignored" } });
        assert_eq!(tool_output(&done), "out.txt\n");
        assert_eq!(tool_output(&json!({ "rawOutput": { "output": "fine", "exit_code": 0 } })), "fine");
        assert_eq!(tool_output(&json!({ "error": { "message": "denied" } })), "denied");
        assert_eq!(tool_output(&json!({})), "");
    }

    #[test]
    fn turns_end_like_claude_turns() {
        let ok = turn_result(&json!({ "stopReason": "end_turn", "usage": { "outputTokens": 61 } }), None, 1200, (9738, 1048576));
        assert_eq!((ok["subtype"].as_str(), ok["is_error"].as_bool()), (Some("success"), Some(false)));
        assert_eq!(ok["usage"]["input_tokens"], 9738);
        assert_eq!(ok["modelUsage"]["antigravity"]["contextWindow"], 1048576);
        let stopped = turn_result(&json!({ "stopReason": "cancelled" }), None, 5, (0, 0));
        assert_eq!(stopped["subtype"], "error_during_execution");
        assert!(stopped.get("usage").is_none());
        let failed = turn_result(&Value::Null, Some("quota exceeded"), 5, (0, 0));
        assert_eq!((failed["is_error"].as_bool(), failed["result"].as_str()), (Some(true), Some("quota exceeded")));
    }

    #[test]
    fn ops_round_trip() {
        let op: Value = serde_json::from_str(&Op::Permission { request_id: "r".into(), allow: true }.encode()).unwrap();
        assert_eq!((op["op"].as_str(), op["requestId"].as_str(), op["allow"].as_bool()), (Some("permission"), Some("r"), Some(true)));
        let op: Value = serde_json::from_str(&Op::Prompt(vec![json!({ "type": "text", "text": "hi" })]).encode()).unwrap();
        assert_eq!(op["content"][0]["text"], "hi");
    }

    /// A real Antigravity quick chat: reads run unasked, a write is put to
    /// the user and declined, and after promotion the same conversation
    /// carries on in a worktree, in a new process. Needs `agy` signed in.
    #[tokio::test]
    #[ignore]
    async fn a_real_chat_asks_before_writing_and_survives_promotion() {
        use crate::agent::tests::wait_for_idle;
        use crate::agent::{respond_permission, send_message, Agents};
        use crate::git;
        use crate::store::{Chat, Repo, Store, Workspace};

        let root = std::env::temp_dir().join(format!("productor-agy-{}", uuid::Uuid::new_v4()));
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
        chat.agent = "antigravity".into();
        chat.model = Some("gemini-3.8-flash-medium".into());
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
        let mut asked = Vec::new();
        for _ in 0..900 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            for request in state.agents.pending().remove("q").unwrap_or_default() {
                asked.push(format!("{} {}", request["toolName"].as_str().unwrap_or(""), request["input"]));
                respond_permission(&handle, "q", request["requestId"].as_str().unwrap(), false).unwrap();
            }
            if state.agents.statuses().get("q").map(String::as_str) == Some("idle") {
                break;
            }
        }
        println!("asked about: {asked:?}");
        let events = state.store.lock().unwrap().read_events("q");
        for e in &events {
            println!("  {}", e.to_string().chars().take(220).collect::<String>());
        }
        assert!(!repo.join("blocked.txt").exists(), "a quick chat wrote a file");
        assert!(!asked.is_empty(), "the write was put to the user");
        assert!(events.iter().any(|e| e["type"] == "user" && e.to_string().contains("zebra-42")), "it read the file");
        assert!(events.iter().any(|e| e.to_string().contains("\"name\":\"Read\"")), "the read shows as Read");
        assert!(events.iter().any(|e| e["type"] == "result" && e["is_error"] == false));
        assert!(events.iter().any(|e| e["type"] == "productor_notice"), "the declined action is noted");
        assert!(events.iter().any(|e| e["type"] == "assistant" && e.to_string().contains("zebra-42")), "it carried on and answered");
        let session = state.store.lock().unwrap().chat("q").unwrap().session_id.clone().expect("the session was saved");

        // Promote by hand, as `promote_chat` does: a new worktree, the same session.
        state.agents.stop("q");
        let worktree = root.join("wt");
        let worktree_str = worktree.to_string_lossy().to_string();
        git::git(&repo, &["worktree", "add", "-q", "-b", "t/wt", &worktree_str, "HEAD"]).await.unwrap();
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
        assert_eq!(state.store.lock().unwrap().chat("q").unwrap().session_id.as_deref(), Some(session.as_str()), "the same conversation carried on");
        let note = std::fs::read_to_string(worktree.join("note.txt")).expect("note.txt was not created in the worktree");
        assert!(note.contains("zebra-42"), "{note}");
        assert!(!repo.join("note.txt").exists(), "it wrote in the old checkout");
        state.agents.stop("q");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Stopping a real Antigravity turn part way ends it as stopped and
    /// leaves the chat ready for the next message. Needs `agy` signed in.
    #[tokio::test]
    #[ignore]
    async fn a_real_turn_can_be_stopped() {
        use crate::agent::tests::wait_for_idle;
        use crate::agent::{interrupt, send_message, Agents};
        use crate::store::{Chat, Store};

        let root = std::env::temp_dir().join(format!("productor-agy-stop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut store = Store::load(root.join("data"));
        let mut chat = Chat::new(None, Some("r".into()), Some(root.to_string_lossy().to_string()));
        chat.id = "s".into();
        chat.agent = "antigravity".into();
        chat.model = Some("gemini-3.8-flash-medium".into());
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

        send_message(&handle, "s", "Write a 2000-word story about a lighthouse keeper. No tools.").unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        interrupt(&handle, "s");
        wait_for_idle(&handle, "s").await;
        let events = state.store.lock().unwrap().read_events("s");
        let result = events.iter().rev().find(|e| e["type"] == "result").expect("the turn ended");
        println!("{result}");
        assert_eq!(result["subtype"], "error_during_execution");

        send_message(&handle, "s", "Reply with just the word ready.").unwrap();
        wait_for_idle(&handle, "s").await;
        let events = state.store.lock().unwrap().read_events("s");
        assert!(events.iter().rev().find(|e| e["type"] == "assistant").unwrap().to_string().to_lowercase().contains("ready"));
        state.agents.stop("s");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A real review by Antigravity, read-only, of the pull request in
    /// `PRODUCTOR_REVIEW_PR` (owner/name#number), in the checkout at
    /// `PRODUCTOR_REVIEW_CWD`. Anything it asks to do is declined, so
    /// nothing is posted. Needs `agy` signed in and `gh` logged in.
    #[tokio::test]
    #[ignore]
    async fn a_real_review_writes_a_review_block() {
        use crate::agent::{respond_permission, send_message, Agents};
        use crate::store::{Chat, Settings, Store};

        let target = std::env::var("PRODUCTOR_REVIEW_PR").unwrap();
        let cwd = std::env::var("PRODUCTOR_REVIEW_CWD").unwrap();
        let model = std::env::var("PRODUCTOR_REVIEW_MODEL").unwrap_or("gemini-4-neon-high".into());
        let (repo, number) = target.split_once('#').unwrap();
        let root = std::env::temp_dir().join(format!("productor-agy-review-{}", uuid::Uuid::new_v4()));
        let mut store = Store::load(root.join("data"));
        let settings = Settings { review_agent: "antigravity".into(), review_model: model, ..Settings::default() };
        let mut chat = Chat::new(None, Some("r".into()), Some(cwd));
        chat.id = "rv".into();
        crate::reviews::assign_reviewer(&mut chat, &settings);
        store.data.chats.push(chat);
        store.data.settings = settings.clone();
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
        let url = format!("https://github.com/{repo}/pull/{number}");
        let subject = crate::reviews::Subject::Pr { repo, number: number.parse().unwrap(), title: "", url: &url, context: "" };
        send_message(&handle, "rv", &crate::reviews::prompt(&subject, &settings)).unwrap();
        let mut asked = Vec::new();
        for _ in 0..3000 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            for request in state.agents.pending().remove("rv").unwrap_or_default() {
                asked.push(format!("{} {}", request["toolName"].as_str().unwrap_or(""), request["input"]));
                respond_permission(&handle, "rv", request["requestId"].as_str().unwrap(), false).unwrap();
            }
            if state.agents.statuses().get("rv").map(String::as_str) == Some("idle") {
                break;
            }
        }
        let events = state.store.lock().unwrap().read_events("rv");
        let tools: Vec<String> = events
            .iter()
            .filter_map(|e| e["message"]["content"][0]["name"].as_str().map(|n| format!("{n} {}", super::clip(&e["message"]["content"][0]["input"].to_string(), 120))))
            .collect();
        println!("tools: {tools:#?}\nasked: {asked:?}");
        let reply: String = events
            .iter()
            .filter(|e| e["type"] == "assistant")
            .filter_map(|e| e["message"]["content"][0]["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let blocks = crate::reviews::blocks(&reply);
        println!("{}", super::clip(&reply, 3000));
        assert_eq!(blocks.len(), 1, "one review block");
        let block = &blocks[0];
        assert_eq!(block["number"].as_i64(), number.parse::<i64>().ok());
        assert!(block["post"]["verdict"].is_string() && block["change"].is_string());
        assert_eq!(block["posted"], false);
        state.agents.stop("rv");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
fn clip(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}
