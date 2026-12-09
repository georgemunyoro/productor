//! Which Claude account Productor's agents run on.
//!
//! By default that is whatever `claude` in a terminal uses. The user can
//! instead give Productor an account of its own, say a work one, while the
//! terminal stays on theirs. Claude Code keys its login to its configuration
//! folder (`CLAUDE_CONFIG_DIR`), keychain entry included, so Productor's
//! account lives in a folder of its own. Everything in that folder that is
//! not about the account links back to the terminal's: settings, skills,
//! plugins and session transcripts are shared, so chats resume across a
//! switch and agents behave the same on either account. The org's own
//! policies and the account's caches stay separate.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

static SEPARATE: AtomicBool = AtomicBool::new(false);

/// What the terminal's configuration folder shares with Productor's own.
/// The rest (`.claude.json` with the account, org policy, caches) is the
/// account's.
const SHARED: &[&str] = &[
    "projects",
    "settings.json",
    "CLAUDE.md",
    "skills",
    "agents",
    "commands",
    "plugins",
    "output-styles",
    "hooks",
    "keybindings.json",
];

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// The terminal's configuration folder.
pub fn terminal_home() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".claude"))
}

/// The file the terminal's account and MCP servers are kept in.
fn terminal_config_file() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(".claude.json"),
        None => home().join(".claude.json"),
    }
}

/// The folder of Productor's own account.
pub fn own_home() -> PathBuf {
    crate::productor_dir().unwrap_or_else(|_| home().join("productor")).join("claude")
}

/// Whether agents use Productor's own account rather than the terminal's.
pub fn separate() -> bool {
    SEPARATE.load(Ordering::Relaxed)
}

/// Chooses the account, readying its folder when it is Productor's own.
pub fn set_separate(on: bool) {
    if on {
        if let Err(e) = prepare(&own_home(), &terminal_home(), &terminal_config_file()) {
            eprintln!("could not ready Productor's Claude folder: {e}");
        }
    }
    SEPARATE.store(on, Ordering::Relaxed);
}

/// The `CLAUDE_CONFIG_DIR` every `claude` Productor starts must be given,
/// when it differs from the one Productor itself was started with.
pub fn config_dir() -> Option<PathBuf> {
    separate().then(own_home)
}

/// The configuration folder `claude` uses when Productor runs it.
pub fn claude_home() -> PathBuf {
    config_dir().unwrap_or_else(terminal_home)
}

pub fn apply(cmd: &mut tokio::process::Command) {
    if let Some(dir) = config_dir() {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
}

pub fn apply_pty(cmd: &mut portable_pty::CommandBuilder) {
    if let Some(dir) = config_dir() {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
}

/// Links what `shared` holds into `own`, and gives `own` the terminal's MCP
/// servers the first time. Links are only added: anything already in `own`
/// is left alone, so this can run on every start.
fn prepare(own: &Path, shared: &Path, shared_config: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(own)?;
    if shared.canonicalize().ok() == own.canonicalize().ok() {
        return Ok(());
    }
    for name in SHARED {
        let source = shared.join(name);
        let target = own.join(name);
        if source.exists() && target.symlink_metadata().is_err() {
            std::os::unix::fs::symlink(&source, &target)?;
        }
    }
    let config = own.join(".claude.json");
    if !config.exists() {
        let servers = std::fs::read_to_string(shared_config)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .map(|c| c["mcpServers"].clone())
            .filter(Value::is_object);
        if let Some(servers) = servers {
            std::fs::write(&config, serde_json::to_string_pretty(&json!({ "mcpServers": servers }))?)?;
        }
    }
    Ok(())
}

fn claude(args: &[&str], use_api_key: bool) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("claude");
    cmd.args(args).current_dir(home()).stdin(Stdio::null()).kill_on_drop(true);
    apply(&mut cmd);
    if !use_api_key {
        cmd.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
    }
    cmd
}

/// Who agents are signed in as, from `claude auth status`.
pub async fn status(use_api_key: bool) -> Result<Value, String> {
    let output = tokio::time::timeout(Duration::from_secs(20), claude(&["auth", "status", "--json"], use_api_key).output())
        .await
        .map_err(|_| "Claude Code did not answer in time.".to_string())?
        .map_err(|e| format!("Could not run claude: {e}"))?;
    // It exits non-zero when signed out, with the same JSON.
    let status: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| String::from_utf8_lossy(&output.stderr).trim().to_string())?;
    Ok(json!({
        "loggedIn": status["loggedIn"].as_bool().unwrap_or(false),
        "method": status["authMethod"],
        "email": status["email"],
        "org": status["orgName"],
        "plan": status["subscriptionType"],
        "apiKeySource": status["apiKeySource"],
    }))
}

/// Signs in to the account in the browser; returns once that is finished.
pub async fn login(sso: bool) -> Result<(), String> {
    let mut args = vec!["auth", "login"];
    if sso {
        args.push("--sso");
    }
    let args: Vec<String> = args.into_iter().map(String::from).collect();
    tokio::task::spawn_blocking(move || crate::mcp::run_in_terminal(&args)).await.map_err(|e| e.to_string())?
}

/// Signs Productor's own account out. The terminal's is never signed out
/// from here.
pub async fn logout() -> Result<(), String> {
    if !separate() {
        return Err("Productor only signs out its own account; sign the terminal's out with `claude auth logout`.".into());
    }
    let output = tokio::time::timeout(Duration::from_secs(20), claude(&["auth", "logout"], false).output())
        .await
        .map_err(|_| "Claude Code did not answer in time.".to_string())?
        .map_err(|e| format!("Could not run claude: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// The models the account offers, as Claude Code lists them in its own
/// `/model` picker: asked of a session that is started and never sent a
/// message, so it costs nothing.
pub async fn models(use_api_key: bool) -> Result<Vec<Value>, String> {
    let mut cmd = claude(
        &[
            "-p",
            "--input-format", "stream-json",
            "--output-format", "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--setting-sources", "",
        ],
        use_api_key,
    );
    cmd.current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("Could not run claude: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("Could not talk to Claude Code.")?;
    let request = json!({ "type": "control_request", "request_id": "models", "request": { "subtype": "initialize" } });
    stdin.write_all(format!("{request}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("Could not read Claude Code.")?).lines();
    let read = async {
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
            if event["type"] == "control_response" && event["response"]["request_id"] == "models" {
                return Ok(parse_models(&event["response"]["response"]));
            }
        }
        Err("Claude Code stopped before listing its models.".to_string())
    };
    let models = tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .map_err(|_| "Claude Code did not list its models in time.".to_string())?;
    drop(stdin);
    let _ = child.kill().await;
    models
}

/// `{ id, label, description, more }` for each model but "default", which
/// the picker shows on its own; `more` marks the ones Claude Code tucks away
/// as older or less used.
fn parse_models(init: &Value) -> Vec<Value> {
    init["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["value"].as_str().filter(|id| *id != "default")?;
            Some(json!({
                "id": id,
                "label": m["displayName"].as_str().unwrap_or(id),
                "description": m["description"].as_str().unwrap_or(""),
                "more": m["overflow"].as_bool().unwrap_or(false),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_everything_but_the_account() {
        let root = std::env::temp_dir().join(format!("productor-account-{}", uuid::Uuid::new_v4()));
        let (own, shared) = (root.join("own"), root.join("shared"));
        std::fs::create_dir_all(shared.join("projects")).unwrap();
        std::fs::create_dir_all(shared.join("skills")).unwrap();
        std::fs::write(shared.join("settings.json"), "{}").unwrap();
        std::fs::write(shared.join("policy-limits.json"), "{}").unwrap();
        let config = root.join(".claude.json");
        std::fs::write(&config, r#"{"oauthAccount":{"emailAddress":"me"},"mcpServers":{"x":{"command":"x"}}}"#).unwrap();

        prepare(&own, &shared, &config).unwrap();
        assert_eq!(std::fs::read_link(own.join("projects")).unwrap(), shared.join("projects"));
        assert_eq!(std::fs::read_link(own.join("settings.json")).unwrap(), shared.join("settings.json"));
        assert!(own.join("skills").is_dir());
        assert!(!own.join("policy-limits.json").exists(), "the org's policy is the account's own");
        let copied: Value = serde_json::from_str(&std::fs::read_to_string(own.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(copied, json!({ "mcpServers": { "x": { "command": "x" } } }), "MCP servers, not the account");

        // Again, after the account has made its own changes: nothing is replaced.
        std::fs::write(own.join(".claude.json"), r#"{"mcpServers":{}}"#).unwrap();
        std::fs::create_dir_all(shared.join("agents")).unwrap();
        prepare(&own, &shared, &config).unwrap();
        assert_eq!(std::fs::read_to_string(own.join(".claude.json")).unwrap(), r#"{"mcpServers":{}}"#);
        assert!(own.join("agents").is_dir(), "added once the terminal has it");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_models_but_the_default() {
        let init = json!({ "models": [
            { "value": "default", "displayName": "Default (recommended)" },
            { "value": "opus", "displayName": "Opus 5.5", "description": "Everyday" },
            { "value": "claude-mythos-1", "displayName": "Mythos", "overflow": true },
        ]});
        assert_eq!(
            parse_models(&init),
            vec![
                json!({ "id": "opus", "label": "Opus 5.5", "description": "Everyday", "more": false }),
                json!({ "id": "claude-mythos-1", "label": "Mythos", "description": "", "more": true }),
            ]
        );
    }
}
