//! Names chats after what they turned out to be about. A chat starts out
//! named after the first line of its first message, which for "review this
//! https://…" is the same for every chat. Once the agent has answered, a
//! small model names it in a few words instead.

use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::process::Command;

use crate::AppState;

/// What a fork's name gets on the end until it has one of its own.
const FORK_SUFFIX: &str = " (fork)";

/// How many existing chats to rename on launch, newest first.
const BACKFILL: usize = 40;

/// Renames the chat if it still has the name it was given from its first
/// message. Called when a turn finishes.
pub fn after_turn<R: Runtime>(app: &AppHandle<R>, chat_id: &str) {
    let wanted = app.state::<AppState>().store.lock().unwrap().chat(chat_id).is_some_and(|c| c.auto_title);
    if wanted {
        let app = app.clone();
        let chat_id = chat_id.to_string();
        tauri::async_runtime::spawn(async move { name(&app, &chat_id).await });
    }
}

/// Renames chats that still carry their first line as a name, a while after
/// launch so as not to compete with the app starting up.
pub fn start<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut chats: Vec<(u64, String)> = {
            let state = app.state::<AppState>();
            let store = state.store.lock().unwrap();
            store.data.chats.iter().filter(|c| c.auto_title && c.turns > 0).map(|c| (c.last_active, c.id.clone())).collect()
        };
        chats.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, chat_id) in chats.into_iter().take(BACKFILL) {
            name(&app, &chat_id).await;
        }
    });
}

async fn name<R: Runtime>(app: &AppHandle<R>, chat_id: &str) {
    let (prompt, use_api_key) = {
        let state = app.state::<AppState>();
        let store = state.store.lock().unwrap();
        if !store.chat(chat_id).is_some_and(|c| c.auto_title) {
            return;
        }
        let turns = crate::history::turns(&store.read_events(chat_id));
        let answered = turns.iter().filter(|t| !t.reply.trim().is_empty());
        // A fork shares its source's first turn; what sets it apart is where
        // it went after.
        let is_fork = store.chat(chat_id).and_then(|c| c.title.as_deref()).is_some_and(|t| t.ends_with(FORK_SUFFIX));
        let Some(turn) = (if is_fork { answered.last() } else { answered.into_iter().next() }) else { return };
        (prompt(&turn.asked, &turn.reply), store.data.settings.use_api_key)
    };
    let Some(title) = ask(&prompt, use_api_key).await else { return };
    {
        let state = app.state::<AppState>();
        let mut store = state.store.lock().unwrap();
        // The user may have renamed it meanwhile; their name wins.
        let Some(chat) = store.chat_mut(chat_id).filter(|c| c.auto_title) else { return };
        chat.title = Some(title);
        chat.auto_title = false;
        let _ = store.save();
    }
    let _ = app.emit("chats-changed", json!({ "chatId": chat_id }));
}

fn prompt(asked: &str, reply: &str) -> String {
    let clip = |text: &str| text.chars().take(1500).collect::<String>();
    format!(
        "Name this conversation between a developer and their coding agent in 2 to 5 words, so they can tell it \
         apart from their other chats in a list. Name the subject, not the request: \"HogQL metadata in browser\", \
         not \"Take a look at this\". When it is a review of one pull request, use \"Review #<number> <subject>\". \
         Reply with the name alone: plain text, no quotes, no full stop.\n\n\
         The developer's first message:\n{}\n\nThe agent's reply:\n{}",
        clip(asked),
        clip(reply),
    )
}

/// Asks a small, fast model for the name, with no tools and nothing saved.
async fn ask(prompt: &str, use_api_key: bool) -> Option<String> {
    match ask_model(prompt, "haiku", use_api_key, Duration::from_secs(60)).await {
        Ok(answer) => clean(&answer),
        Err(e) => {
            eprintln!("naming a chat failed: {e}");
            None
        }
    }
}

/// One answer from Claude to a prompt, with no tools, no MCP servers, none
/// of the user's settings and nothing saved: a plain question and answer.
pub async fn ask_model(prompt: &str, model: &str, use_api_key: bool, timeout: Duration) -> Result<String, String> {
    use tokio::io::AsyncWriteExt;
    let mut cmd = Command::new("claude");
    // The prompt goes in on stdin: `--tools` takes a list, and would read a
    // prompt after it as one more tool name.
    cmd.args(["-p", "--model", model, "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "", "--tools", ""])
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::account::apply(&mut cmd);
    if !use_api_key {
        cmd.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not run Claude Code: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("Could not talk to Claude Code.")?;
    stdin.write_all(prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    drop(stdin);
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "Claude took too long to answer.".to_string())?
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// The model's answer as a name, or nothing if it did not give one.
fn clean(answer: &str) -> Option<String> {
    let line = answer.lines().map(str::trim).find(|l| !l.is_empty())?;
    let name = line.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '.' | '“' | '”')).trim();
    let name = name.strip_prefix("Name:").map_or(name, str::trim);
    (!name.is_empty() && name.chars().count() <= 60).then(|| name.to_string())
}

/// Whether a chat's name is still the first line of its first message,
/// which is how chats were named before this module existed. `log` is the
/// chat's transcript file.
pub fn named_from_first_line(title: &str, log: &std::path::Path) -> bool {
    use std::io::BufRead;
    // A fork of such a chat carries the same name with "(fork)" added.
    let mut title = title;
    while let Some(rest) = title.strip_suffix(FORK_SUFFIX) {
        title = rest;
    }
    let Ok(file) = std::fs::File::open(log) else { return false };
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        if !line.contains("\"productor_user\"") {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
        let text = event["text"].as_str().unwrap_or("");
        let first = text.lines().next().unwrap_or("").trim();
        let expected: String = if first.is_empty() { "Attachment".into() } else { first.chars().take(60).collect() };
        return title == expected;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_cleaned_into_names() {
        assert_eq!(clean("\"HogQL metadata in browser.\"\n").as_deref(), Some("HogQL metadata in browser"));
        assert_eq!(clean("\n  Name: Review #113716 operator parsing\n").as_deref(), Some("Review #113716 operator parsing"));
        assert_eq!(clean("   \n"), None);
        assert_eq!(clean(&"word ".repeat(30)), None, "a ramble is not a name");
    }

    #[test]
    fn old_names_taken_from_the_first_line_are_recognised() {
        let dir = std::env::temp_dir().join(format!("productor-naming-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("c.jsonl");
        let long = format!("Take a look at this {}", "x".repeat(80));
        std::fs::write(&log, format!("{}\n", json!({ "type": "productor_user", "text": format!("{long}\nmore"), "ts": 1 }))).unwrap();
        let first_line: String = long.chars().take(60).collect();
        assert!(named_from_first_line(&first_line, &log));
        assert!(!named_from_first_line("Login redirect fix", &log));
        assert!(!named_from_first_line(&first_line, &dir.join("missing.jsonl")));
        assert!(named_from_first_line(&format!("{first_line} (fork) (fork)"), &log), "forks of it too");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod live {
    #[tokio::test]
    #[ignore]
    async fn asks_claude_for_a_name() {
        let prompt = super::prompt("review this pr https://github.com/PostHog/posthog/pull/130046", "The change adds a funnel table function to HogQL…");
        println!("{:?}", super::ask(&prompt, false).await);
    }
}
