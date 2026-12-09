//! Shows and changes the MCP servers Claude Code agents can use.
//!
//! Productor keeps no list of its own. The servers live in Claude Code's
//! user-level configuration, the same ones `claude mcp add --scope user`
//! writes, so a server added here is also there in a terminal and the other
//! way round. The file is read directly, since that is quick and gives each
//! server's exact settings; every change goes through the `claude mcp`
//! command, which validates it.

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where Claude Code keeps its configuration, if somewhere other than the
/// home directory: Productor's own account, or wherever it was told to look.
fn config_dir() -> Option<PathBuf> {
    crate::account::config_dir().or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from))
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// The user-level servers, as `{ name, config }`, in name order.
pub fn servers(config_dir: Option<&Path>) -> Vec<Value> {
    let file = config_dir.map(Path::to_path_buf).or_else(self::config_dir).unwrap_or_else(home).join(".claude.json");
    let config: Value = std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let mut servers: Vec<Value> = config["mcpServers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, config)| json!({ "name": name, "config": config }))
        .collect();
    servers.sort_by_key(|server| server["name"].as_str().unwrap_or("").to_lowercase());
    servers
}

/// Runs `claude mcp <args>` and returns what it printed, or what it said
/// went wrong.
async fn claude(args: &[&str], config_dir: Option<&Path>, limit: Duration) -> Result<String, String> {
    let mut command = tokio::process::Command::new("claude");
    // Away from any repository, so only servers that apply everywhere count.
    command.arg("mcp").args(args).current_dir(home()).stdin(Stdio::null()).kill_on_drop(true);
    match config_dir {
        Some(dir) => command.env("CLAUDE_CONFIG_DIR", dir),
        None => {
            crate::account::apply(&mut command);
            &mut command
        }
    };
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| "Claude Code did not answer in time.".to_string())?
        .map_err(|e| format!("Could not run claude: {e}"))?;
    let printed = String::from_utf8_lossy(&output.stdout).to_string();
    if output.status.success() {
        return Ok(printed);
    }
    let said = format!("{}\n{printed}", String::from_utf8_lossy(&output.stderr));
    Err(said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("Claude Code refused the change.").to_string())
}

/// Reads `claude mcp list`: one server per line, as
/// `name: command or address - ✔ Connected`. Lines that are not servers are
/// skipped.
fn parse_list(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| {
            // The mark after " - " says how the server is; a name or command
            // may itself contain " - ".
            let (at, mark) = line.match_indices(" - ").find_map(|(at, _)| {
                let mut rest = line[at + 3..].chars();
                let mark = rest.next()?;
                (rest.next() == Some(' ') && "✔✓✘✗!-⏸".contains(mark)).then_some((at, mark))
            })?;
            let (name, target) = line[..at].split_once(": ")?;
            let said = line[at + 3 + mark.len_utf8()..].trim();
            let (state, detail) = match mark {
                '✔' | '✓' => ("connected", ""),
                '!' => ("needs_auth", ""),
                '✘' | '✗' => ("failed", said.split_once(" — ").map_or(said, |(_, why)| why)),
                _ => ("off", said),
            };
            Some(json!({ "name": name.trim(), "target": target.trim(), "state": state, "detail": detail }))
        })
        .collect()
}

/// Connects to every server Claude Code knows of, the ones from claude.ai
/// and plugins included, and says how each is doing.
pub async fn check(config_dir: Option<&Path>) -> Result<Vec<Value>, String> {
    let listed = claude(&["list"], config_dir, Duration::from_secs(120)).await?;
    Ok(parse_list(&listed))
}

/// Adds a server, or changes the one named `replaces`. Claude Code cannot
/// change a server in place, so that one is removed first and put back if
/// the new settings are refused.
pub async fn save(name: &str, config: &Value, replaces: Option<&str>, config_dir: Option<&Path>) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("A server's name can only have letters, numbers, hyphens and underscores.".into());
    }
    let taken = |wanted: &str| servers(config_dir).into_iter().find(|server| server["name"] == wanted);
    if replaces != Some(name) && taken(name).is_some() {
        return Err(format!("There is already a server named {name}."));
    }
    let limit = Duration::from_secs(30);
    let previous = replaces.and_then(|old| taken(old).map(|server| (old, server["config"].to_string())));
    if let Some((old, _)) = &previous {
        claude(&["remove", "--scope", "user", old], config_dir, limit).await?;
    }
    let added = claude(&["add-json", "--scope", "user", name, &config.to_string()], config_dir, limit).await;
    if let (Err(_), Some((old, settings))) = (&added, &previous) {
        let _ = claude(&["add-json", "--scope", "user", old, settings], config_dir, limit).await;
    }
    added.map(|_| ())
}

pub async fn remove(name: &str, config_dir: Option<&Path>) -> Result<(), String> {
    claude(&["remove", "--scope", "user", name], config_dir, Duration::from_secs(30)).await.map(|_| ())
}

/// Removes terminal colour and link codes from what a command printed.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // A link or title: runs to a bell or an escape-backslash.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            // A colour or cursor code: runs to its first letter.
            Some('[') => while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {},
            _ => {}
        }
    }
    out
}

/// Signs in to a server that wants it. Claude Code opens the browser and
/// waits there for the sign-in to finish; it insists on a terminal to do
/// that, so it is given one nobody sees.
pub async fn login(name: String) -> Result<(), String> {
    let args = vec!["mcp".to_string(), "login".to_string(), name];
    tokio::task::spawn_blocking(move || run_in_terminal(&args)).await.map_err(|e| e.to_string())?
}

/// Runs a `claude` sign-in in a terminal nobody sees, since it insists on
/// one, and waits up to five minutes for it to be finished in the browser.
pub fn run_in_terminal(args: &[String]) -> Result<(), String> {
    let size = PtySize { rows: 24, cols: 200, pixel_width: 0, pixel_height: 0 };
    let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
    let mut command = CommandBuilder::new("claude");
    command.args(args);
    command.cwd(home());
    command.env("TERM", "xterm-256color");
    crate::account::apply_pty(&mut command);
    let mut child = pair.slave.spawn_command(command).map_err(|e| format!("Could not run claude: {e}"))?;
    drop(pair.slave);

    let printed = Arc::new(Mutex::new(Vec::new()));
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let sink = printed.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });

    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                return Err("The sign-in was not finished in the browser within five minutes.".into());
            }
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    };
    // Give the reader a moment to take in the last of the output.
    std::thread::sleep(Duration::from_millis(150));
    let said = plain(&String::from_utf8_lossy(&printed.lock().unwrap()));
    let last = said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("").to_string();
    // Asked to sign in to a server that has no sign-in, Claude Code says so
    // and still reports success.
    if status.success() && !last.contains("doesn't support") {
        Ok(())
    } else if last.is_empty() {
        Err("Claude Code could not finish the sign-in.".into())
    } else {
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_how_each_server_is_doing() {
        let listed = "Checking MCP server health…\n\n\
            claude.ai Google Sheets: https://sheetsmcp.googleapis.com/mcp/v1 - ✔ Connected\n\
            claude.ai Linear: https://mcp.linear.app/mcp - ! Needs authentication\n\
            plugin:cloudflare:cloudflare-docs: https://docs.mcp.cloudflare.com/mcp (HTTP) - ✔ Connected\n\
            plugin:discord:discord: bun run --cwd /p/discord/0.0.6 --shell=bun --silent start - ✔ Connected\n\
            plugin:engineering:google calendar:  (HTTP) - - Not configured\n\
            posthog-local: http://localhost:8787/mcp (HTTP) - ✘ Failed to connect — ECONNREFUSED: Unable to connect.\n\
            grafana-us: /Users/me/.local/bin/mcp-grafana  - ✔ Connected\n\
            odd: sh -c 'a - b' - ✘ Failed to connect — -32601: Method not found\n";
        let servers = parse_list(listed);
        let row = |name: &str| servers.iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("{name} is missing")).clone();
        assert_eq!(servers.len(), 8, "the heading is not a server");
        assert_eq!(row("claude.ai Google Sheets")["state"], "connected");
        assert_eq!(row("claude.ai Linear")["state"], "needs_auth");
        assert_eq!(row("plugin:cloudflare:cloudflare-docs")["target"], "https://docs.mcp.cloudflare.com/mcp (HTTP)");
        assert_eq!(row("plugin:discord:discord")["target"], "bun run --cwd /p/discord/0.0.6 --shell=bun --silent start");
        assert_eq!(row("plugin:engineering:google calendar")["state"], "off");
        assert_eq!(row("plugin:engineering:google calendar")["detail"], "Not configured");
        assert_eq!(row("posthog-local")["state"], "failed");
        assert_eq!(row("posthog-local")["detail"], "ECONNREFUSED: Unable to connect.");
        assert_eq!(row("grafana-us")["target"], "/Users/me/.local/bin/mcp-grafana");
        assert_eq!(row("odd")["target"], "sh -c 'a - b'", "a dash in a command is not the status");
        assert_eq!(row("odd")["detail"], "-32601: Method not found");
    }

    #[test]
    fn strips_terminal_codes() {
        let printed = "\u{1b}]8;;https://x.test/a\u{7}\u{1b}[94mhttps://x.test/a\u{1b}[39m\u{1b}]8;;\u{7}\r\n\u{1b}[1G\u{1b}[0JDone";
        assert_eq!(plain(printed), "https://x.test/a\r\nDone");
    }

    /// The sign-in runs in a terminal of its own and what Claude Code says
    /// there comes back. Needs `claude` on PATH.
    #[tokio::test]
    #[ignore]
    async fn sign_in_says_why_it_could_not_start() {
        let refused = login("productor-no-such-server".into()).await.unwrap_err();
        assert!(refused.contains("No MCP server named"), "{refused}");
    }

    /// Adds, changes, renames and removes servers in a configuration of its
    /// own, through the real `claude` command. Needs `claude` on PATH, but
    /// no login: cargo test mcp -- --ignored
    #[tokio::test]
    #[ignore]
    async fn changes_servers_through_claude_code() {
        let dir = std::env::temp_dir().join(format!("productor-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = Some(dir.as_path());
        let names = || servers(at).iter().map(|s| s["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let config = |name: &str| servers(at).into_iter().find(|s| s["name"] == name).map(|s| s["config"].clone());

        assert!(names().is_empty());
        let stdio = json!({ "type": "stdio", "command": "cat", "args": ["-u"], "env": { "KEY": "a b" } });
        save("files", &stdio, None, at).await.unwrap();
        save("web", &json!({ "type": "http", "url": "https://example.com/mcp", "headers": { "X-Key": "k" } }), None, at).await.unwrap();
        assert_eq!(names(), ["files", "web"]);
        assert_eq!(config("files").unwrap(), stdio);

        assert!(save("bad name", &stdio, None, at).await.is_err());
        assert!(save("web", &stdio, None, at).await.unwrap_err().contains("already"), "a new server may not take another's name");

        // Changing a server keeps its name; a refused change keeps the server.
        let changed = json!({ "type": "stdio", "command": "cat", "args": [], "env": {} });
        save("files", &changed, Some("files"), at).await.unwrap();
        assert_eq!(config("files").unwrap()["args"], json!([]));
        let refused = save("files", &json!({ "type": "http" }), Some("files"), at).await;
        assert!(refused.is_err());
        assert_eq!(config("files").unwrap(), changed, "the old settings were put back");

        save("docs", &changed, Some("files"), at).await.unwrap();
        assert_eq!(names(), ["docs", "web"]);
        assert!(save("web", &changed, Some("docs"), at).await.is_err(), "renaming onto another server is refused");
        assert_eq!(names(), ["docs", "web"]);

        remove("web", at).await.unwrap();
        assert_eq!(names(), ["docs"]);
        assert!(remove("web", at).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
