//! The user's own open pull requests, each with where it stands on GitHub
//! and the chats that worked on it, so picking one back up starts in the
//! chat that knows it best.
//!
//! Workspaces are long-lived and the agent makes a feature branch inside
//! one before pushing, so a workspace's own branch name says little. What
//! a worktree has checked out is in its reflog; what a chat did is in its
//! transcript. A chat is related to a pull request when it opened it,
//! created or pushed its branch, or mentions it, or when it sits in a
//! workspace that has the branch checked out right now.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Runtime};

use crate::store::{Chat, LinkedPr, Workspace};
use crate::triage::gh_json;
use crate::{agent, git, inbox, pr, AppState};

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Related {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub title: String,
    /// Why it is here, for the user.
    pub reason: String,
    /// Its worktree has the pull request's branch checked out now.
    pub on_branch: bool,
    /// It is a workspace chat, so it can change and push code.
    pub can_act: bool,
    pub last_active: u64,
    #[serde(skip)]
    score: u64,
}

/// What one transcript says: how often it mentions each pull request (by
/// `owner/name#number`), which it opened, and which branches it created or
/// pushed.
#[derive(Default, Clone, Debug)]
struct Evidence {
    mentions: HashMap<String, u32>,
    opened: Vec<String>,
    branches: HashSet<String>,
}

/// What a workspace's worktree has checked out, now and ever.
#[derive(Default, Clone, Debug)]
struct Checkout {
    current: String,
    touched: HashSet<String>,
}

/// Every open pull request of the user's, newest activity first.
pub async fn list<R: Runtime>(app: &AppHandle<R>) -> Result<Vec<Value>, String> {
    let query = "query{search(query:\"is:pr is:open author:@me archived:false sort:updated-desc\", type:ISSUE, first:50){nodes{\
                 ... on PullRequest{number title url isDraft updatedAt headRefName mergeable reviewDecision \
                 repository{nameWithOwner} \
                 latestOpinionatedReviews(first:20){nodes{author{login} state}} \
                 reviewRequests(first:20){nodes{requestedReviewer{... on User{login} ... on Team{name}}}} \
                 reviewThreads(first:100){nodes{isResolved isOutdated}} \
                 commits(last:1){nodes{commit{statusCheckRollup{state}}}}}}}}";
    let query = format!("query={query}");
    let args = ["api", "graphql", "-f", query.as_str()];
    let (found, (chats, workspaces, slugs, checkouts, dir)) = tokio::join!(gh_json(&args), local_state(app));
    let prs: Vec<Value> = found?["data"]["search"]["nodes"].as_array().cloned().unwrap_or_default();
    let ids: Vec<String> = chats.iter().map(|c| c.id.clone()).collect();
    let evidence = tauri::async_runtime::spawn_blocking(move || index(&dir, &ids)).await.map_err(|e| e.to_string())?;

    Ok(prs
        .iter()
        .filter(|pr| pr["number"].is_i64())
        .map(|pr| {
            let repo = pr["repository"]["nameWithOwner"].as_str().unwrap_or("").to_lowercase();
            let number = pr["number"].as_i64().unwrap_or(0);
            let branch = pr["headRefName"].as_str().unwrap_or("");
            let here: Vec<&Workspace> = workspaces.iter().filter(|w| slugs.get(&w.repo_id) == Some(&repo)).collect();
            let related = related(&format!("{repo}#{number}"), branch, &here, &checkouts, &chats, &evidence);
            json!({
                "repo": repo,
                "number": number,
                "title": pr["title"],
                "url": pr["url"],
                "draft": pr["isDraft"],
                "updatedAt": pr["updatedAt"],
                "branch": branch,
                "state": state_of(pr),
                "related": related,
            })
        })
        .collect())
}

type Local = (Vec<Chat>, Vec<Workspace>, HashMap<String, String>, HashMap<String, Checkout>, PathBuf);

/// The chats and workspaces, which GitHub repository each of Productor's
/// repositories is, and what each workspace has checked out.
async fn local_state<R: Runtime>(app: &AppHandle<R>) -> Local {
    let (chats, workspaces, repos, dir) = {
        let state = app.state::<AppState>();
        let store = state.store.lock().unwrap();
        let dir = store.chat_log("x").parent().map(Path::to_path_buf).unwrap_or_default();
        (store.data.chats.clone(), store.data.workspaces.clone(), store.data.repos.clone(), dir)
    };
    let mut slugs = HashMap::new();
    for repo in &repos {
        let remote = git::git(Path::new(&repo.path), &["remote", "get-url", "origin"]).await.unwrap_or_default();
        if let Some(slug) = inbox::repo_slug(&remote) {
            slugs.insert(repo.id.clone(), slug.to_lowercase());
        }
    }
    let mut checkouts = HashMap::new();
    for w in workspaces.iter().filter(|w| !w.archived && Path::new(&w.path).exists()) {
        let dir = Path::new(&w.path);
        let current = git::git(dir, &["branch", "--show-current"]).await.unwrap_or_default().trim().to_string();
        let reflog = git::git(dir, &["reflog", "--format=%gs"]).await.unwrap_or_default();
        checkouts.insert(w.id.clone(), Checkout { touched: checked_out(&reflog), current });
    }
    (chats, workspaces, slugs, checkouts, dir)
}

/// Branches a worktree has had checked out, from its reflog.
fn checked_out(reflog: &str) -> HashSet<String> {
    reflog
        .lines()
        .filter_map(|line| line.strip_prefix("checkout: moving from "))
        .flat_map(|rest| rest.splitn(2, " to ").map(str::trim).map(String::from).collect::<Vec<_>>())
        .filter(|b| !b.is_empty())
        .collect()
}

/// Where a pull request stands, in the terms the page shows.
fn state_of(pr: &Value) -> Value {
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let reviews = nodes(&pr["latestOpinionatedReviews"]);
    let by = |state: &str| -> Vec<String> {
        reviews.iter().filter(|r| r["state"] == state).filter_map(|r| r["author"]["login"].as_str().map(String::from)).collect()
    };
    let waiting: Vec<String> = nodes(&pr["reviewRequests"])
        .iter()
        .filter_map(|r| r["requestedReviewer"]["login"].as_str().or(r["requestedReviewer"]["name"].as_str()).map(String::from))
        .collect();
    let unresolved = nodes(&pr["reviewThreads"]).iter().filter(|t| t["isResolved"] == false).count();
    let ci = match pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => "passing",
        Some("FAILURE" | "ERROR") => "failing",
        Some("PENDING" | "EXPECTED") => "pending",
        _ => "none",
    };
    let approved_by = by("APPROVED");
    let changes_requested_by = by("CHANGES_REQUESTED");
    let conflicting = pr["mergeable"] == "CONFLICTING";
    let decision = pr["reviewDecision"].as_str().unwrap_or("");
    let ready = pr["isDraft"] == false
        && !conflicting
        && !matches!(ci, "failing" | "pending")
        && changes_requested_by.is_empty()
        && (decision == "APPROVED" || (decision.is_empty() && !approved_by.is_empty()));
    json!({
        "ci": ci,
        "approvedBy": approved_by,
        "changesRequestedBy": changes_requested_by,
        "waitingOn": waiting,
        "unresolvedThreads": unresolved,
        "conflicting": conflicting,
        "ready": ready,
    })
}

/// The chats that worked on a pull request, the one best placed to pick
/// it up first.
fn related(
    key: &str,
    branch: &str,
    workspaces: &[&Workspace],
    checkouts: &HashMap<String, Checkout>,
    chats: &[Chat],
    evidence: &HashMap<String, Evidence>,
) -> Vec<Related> {
    let workspace = |id: &Option<String>| id.as_deref().and_then(|id| workspaces.iter().find(|w| w.id == id).copied());
    let mut found: Vec<Related> = chats
        .iter()
        // Reviews of other people's pull requests are not this work.
        .filter(|c| c.inbox_id.is_none() && c.linked_pr.is_none())
        .filter_map(|chat| {
            let ws = workspace(&chat.workspace_id);
            let checkout = ws.and_then(|w| checkouts.get(&w.id));
            let on_branch = !branch.is_empty() && checkout.is_some_and(|c| c.current == branch);
            let touched = !branch.is_empty() && checkout.is_some_and(|c| c.touched.contains(branch));
            let seen = evidence.get(&chat.id);
            let count = seen.and_then(|e| e.mentions.get(key)).copied().unwrap_or(0);
            let opened = seen.is_some_and(|e| e.opened.iter().any(|k| k == key));
            let made_branch = !branch.is_empty() && seen.is_some_and(|e| e.branches.contains(branch));
            // In a workspace that has worked on many things, a chat with
            // nothing to say about this one is not related to it.
            if !(opened || made_branch || count > 0 || on_branch) {
                return None;
            }
            let reason = if opened {
                "Opened this PR".to_string()
            } else if made_branch {
                "Created or pushed its branch".to_string()
            } else if count > 0 {
                format!("Mentions it {}", if count == 1 { "once".to_string() } else { format!("{count} times") })
            } else {
                "Its workspace has the branch checked out".to_string()
            };
            let score = u64::from(opened) * 800
                + u64::from(made_branch) * 600
                + u64::from(on_branch) * 300
                + u64::from(touched) * 100
                + u64::from(ws.is_some()) * 50
                + u64::from(count.min(50)) * 4;
            Some(Related {
                chat_id: chat.id.clone(),
                workspace_id: chat.workspace_id.clone(),
                workspace_name: ws.map(|w| w.name.clone()),
                title: chat.title.clone().unwrap_or_else(|| "Untitled chat".into()),
                reason,
                on_branch,
                can_act: ws.is_some_and(|w| !w.archived),
                last_active: chat.last_active,
                score,
            })
        })
        .collect();
    // A fork carries its source's history, so the forks of the chat that
    // opened the pull request (or made its branch) seem to have done so too.
    // The earliest is the one that did; the rest say they are forks of it.
    for (claim, fork_reason) in [("Opened this PR", "Fork of the chat that opened it"), ("Created or pushed its branch", "Fork of the chat that made its branch")] {
        let created = |r: &Related| chats.iter().find(|c| c.id == r.chat_id).map_or(u64::MAX, |c| c.created_at);
        let first = found.iter().filter(|r| r.reason == claim).min_by_key(|r| created(r)).map(|r| r.chat_id.clone());
        for r in found.iter_mut().filter(|r| r.reason == claim && Some(&r.chat_id) != first.as_ref()) {
            r.reason = fork_reason.to_string();
        }
    }
    found.sort_by(|a, b| b.score.cmp(&a.score).then(b.last_active.cmp(&a.last_active)));
    found
}

/// What each chat's transcript says, read again only for transcripts that
/// changed since last time.
fn index(dir: &Path, chat_ids: &[String]) -> HashMap<String, Evidence> {
    static CACHE: Mutex<Option<HashMap<PathBuf, (SystemTime, u64, Evidence)>>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    let cache = cache.get_or_insert_with(HashMap::new);
    let mut out = HashMap::new();
    for id in chat_ids {
        let path = dir.join(format!("{id}.jsonl"));
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
        let evidence = match cache.get(&path).filter(|(at, len, _)| (*at, *len) == stamp) {
            Some((_, _, e)) => e.clone(),
            None => {
                let text = std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                let e = scan(&text);
                cache.insert(path, (stamp.0, stamp.1, e.clone()));
                e
            }
        };
        out.insert(id.clone(), evidence);
    }
    out
}

/// Reads a transcript for pull request URLs, the pull requests its own
/// `gh pr create` commands opened, and the branches its commands created
/// or pushed.
fn scan(text: &str) -> Evidence {
    let mut evidence = Evidence::default();
    for url in pr_urls(text) {
        *evidence.mentions.entry(url).or_default() += 1;
    }
    // `gh pr create` calls the agent made, by tool call id, until their
    // output comes back.
    let mut creating = HashSet::new();
    for line in text.lines() {
        let is_command = line.contains("\"tool_use\"") && (line.contains("gh pr create") || line.contains("git "));
        let is_result = line.contains("\"tool_result\"") && !creating.is_empty();
        if !is_command && !is_result {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        for block in event["message"]["content"].as_array().into_iter().flatten() {
            if block["type"] == "tool_use" {
                let command = block["input"]["command"].as_str().unwrap_or("");
                if command.contains("gh pr create") {
                    creating.insert(block["id"].as_str().unwrap_or("").to_string());
                }
                evidence.branches.extend(branches_in(command));
            } else if block["type"] == "tool_result" && creating.remove(block["tool_use_id"].as_str().unwrap_or("")) {
                for url in pr_urls(&block["content"].to_string()) {
                    if !evidence.opened.contains(&url) {
                        evidence.opened.push(url);
                    }
                }
            }
        }
    }
    evidence
}

/// Every `github.com/<owner>/<name>/pull/<number>` in a text, as `owner/name#number`.
fn pr_urls(text: &str) -> Vec<String> {
    let marker = "github.com/";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(i) = text[at..].find(marker) {
        let start = at + i + marker.len();
        at = start;
        let mut parts = text[start..].splitn(4, '/');
        let (Some(owner), Some(name), Some("pull")) = (parts.next(), parts.next(), parts.next()) else { continue };
        let digits: String = parts.next().unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
        let valid = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !digits.is_empty() && valid(owner) && valid(name) {
            found.push(format!("{}/{}#{digits}", owner.to_lowercase(), name.to_lowercase()));
        }
    }
    found
}

/// Branches a shell command creates or pushes.
fn branches_in(command: &str) -> Vec<String> {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || c == ';' || c == '&' || c == '|')
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_matches(|c| c == '"' || c == '\''))
        .collect();
    let mut found = Vec::new();
    for (i, w) in words.iter().enumerate() {
        match *w {
            // git checkout -b X / git switch -c X
            "-b" | "-B" | "-c" | "-C" if i > 0 && matches!(words[i - 1], "checkout" | "switch") => {
                if let Some(name) = words.get(i + 1).filter(|n| !n.starts_with('-')) {
                    found.push(name.to_string());
                }
            }
            // git push [flags] <remote> <branch>[:<their branch>]
            "push" if i > 0 && words[i - 1] == "git" => {
                let rest: Vec<&str> = words[i + 1..].iter().copied().take_while(|a| *a != "git").filter(|a| !a.starts_with('-')).take(2).collect();
                if let [_, refspec] = rest.as_slice() {
                    found.push(refspec.split(':').next().unwrap_or("").trim_start_matches('+').to_string());
                }
            }
            _ => {}
        }
    }
    found.into_iter().filter(|b| !b.is_empty() && b != "HEAD").collect()
}

/// What the page's buttons ask of a chat about a pull request.
pub async fn act<R: Runtime>(app: &AppHandle<R>, chat_id: &str, repo: &str, number: i64, action: &str, text: Option<String>) -> Result<(), String> {
    let (dir, in_workspace) = {
        let state = app.state::<AppState>();
        let store = state.store.lock().unwrap();
        let chat = store.chat(chat_id).ok_or("That chat no longer exists.")?;
        let dir = match &chat.workspace_id {
            Some(id) => store.workspace(id).map(|w| w.path.clone()),
            None => chat.cwd.clone(),
        };
        (PathBuf::from(dir.ok_or("That chat has no directory.")?), chat.workspace_id.is_some())
    };
    if agent::is_busy(app, chat_id) {
        return Err("That chat's agent is in the middle of a turn. Try again when it has finished.".into());
    }
    if action != "ask" && !in_workspace {
        return Err("Only a workspace chat can change and push code. Pick one, or open the pull request as a workspace.".into());
    }
    let status = pr::fetch_status(&dir, Some(&LinkedPr { repo: repo.to_string(), number }))
        .await?
        .ok_or("GitHub did not find that pull request.")?;
    let branch = gh_json(&["pr", "view", &number.to_string(), "--repo", repo, "--json", "headRefName"])
        .await
        .ok()
        .and_then(|v| v["headRefName"].as_str().map(String::from))
        .unwrap_or_default();
    let current = git::git(&dir, &["branch", "--show-current"]).await.unwrap_or_default().trim().to_string();
    let message = match action {
        "ask" => {
            let text = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).ok_or("Say what to ask.")?;
            format!("About my pull request #{number} ({}), on branch `{branch}`:\n\n{text}", status.url)
        }
        "fix_ci" | "address_comments" | "resolve_conflicts" => {
            let task = match action {
                "fix_ci" => pr::fix_ci_prompt(&status),
                "resolve_conflicts" => pr::resolve_conflicts_prompt(&status),
                _ => pr::address_comments_prompt(&status, pr::threads_of(&dir, repo, number).await.ok().as_deref()),
            };
            format!("{}{}", checkout_first(&branch, &current), task.replace("this workspace's pull request", "the pull request"))
        }
        _ => return Err(format!("Unknown action: {action}")),
    };
    agent::send_message(app, chat_id, &message)
}

/// What an agent is told when its worktree is not on the pull request's
/// branch.
fn checkout_first(branch: &str, current: &str) -> String {
    if branch.is_empty() || branch == current {
        return String::new();
    }
    format!(
        "This is about the branch `{branch}`, which is not checked out in this worktree (it is on `{}`). Before \
         anything else, commit or stash any work in progress here, then `git fetch origin {branch}` and \
         `git checkout {branch}`, making sure it matches what is pushed. When you are done, say which branch \
         you left checked out.\n\n",
        if current.is_empty() { "a detached HEAD" } else { current }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, workspace: Option<&str>, last_active: u64) -> Chat {
        let mut c = Chat::new(workspace.map(String::from), None, None);
        c.id = id.into();
        c.title = Some(format!("chat {id}"));
        c.last_active = last_active;
        c
    }

    fn workspace(id: &str) -> Workspace {
        Workspace {
            id: id.into(), repo_id: "r".into(), name: id.into(), branch: format!("george/{id}"), path: format!("/w/{id}"),
            created_at: 0, archived: false, base_sha: None, group_id: None, auto_pr: false, ci_fix_sha: None,
            ci_fix_attempts: 0, handled_threads: vec![], linked_pr: None, auto_push: false, conflict_sha: None,
        }
    }

    fn line(content: Value) -> String {
        json!({ "type": "assistant", "message": { "content": [content] } }).to_string()
    }

    #[test]
    fn reads_what_a_chat_did() {
        let transcript = [
            line(json!({ "type": "text", "text": "Open a PR with gh pr create when ready. See https://github.com/o/r/pull/1." })),
            line(json!({ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "git checkout -b george/fix-login && git push -u origin george/fix-login" } })),
            line(json!({ "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "gh pr create --fill" } })),
            json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t2", "content": "https://github.com/PostHog/posthog/pull/145001\n" }] } }).to_string(),
            line(json!({ "type": "text", "text": "Opened https://github.com/PostHog/posthog/pull/145001 (see github.com/o/r/pull/7/files too)" })),
        ]
        .join("\n");
        let e = scan(&transcript);
        assert_eq!(e.opened, vec!["posthog/posthog#145001".to_string()], "only what its own gh pr create printed; prose naming the command does not count");
        assert_eq!(e.mentions.get("posthog/posthog#145001"), Some(&2));
        assert_eq!(e.mentions.get("o/r#1"), Some(&1));
        assert!(e.branches.contains("george/fix-login"));

        assert_eq!(branches_in("git switch -c feat/x"), vec!["feat/x"]);
        assert_eq!(branches_in("git push --force-with-lease origin feat/x"), vec!["feat/x"]);
        assert_eq!(branches_in("git push origin HEAD"), Vec::<String>::new());
        assert_eq!(branches_in("git push && git status"), Vec::<String>::new());
    }

    #[test]
    fn reads_which_branches_a_worktree_had_out() {
        let reflog = "commit: wip\ncheckout: moving from george/oslo to feat/a\ncheckout: moving from feat/a to feat/b\nreset: moving to HEAD";
        assert_eq!(checked_out(reflog), HashSet::from(["george/oslo".into(), "feat/a".into(), "feat/b".into()]));
    }

    #[test]
    fn the_chat_best_placed_to_pick_it_up_comes_first() {
        let (sofia, athens) = (workspace("sofia"), workspace("athens"));
        let checkouts = HashMap::from([
            ("sofia".to_string(), Checkout { current: "feat/other".into(), touched: HashSet::from(["feat/x".into()]) }),
            ("athens".to_string(), Checkout { current: "feat/x".into(), touched: HashSet::from(["feat/x".into()]) }),
        ]);
        let key = "o/r#7";
        let chats = vec![
            chat("standup", None, 90),
            chat("sofia-opener", Some("sofia"), 5),
            chat("sofia-unrelated", Some("sofia"), 80),
            chat("athens-new", Some("athens"), 70),
            chat("athens-brancher", Some("athens"), 1),
            {
                let mut review = chat("review", None, 100);
                review.inbox_id = Some("i".into());
                review
            },
        ];
        let evidence = HashMap::from([
            ("standup".to_string(), Evidence { mentions: HashMap::from([(key.into(), 9)]), ..Evidence::default() }),
            ("sofia-opener".to_string(), Evidence { opened: vec![key.into()], mentions: HashMap::from([(key.into(), 2)]), ..Evidence::default() }),
            ("athens-brancher".to_string(), Evidence { branches: HashSet::from(["feat/x".into()]), ..Evidence::default() }),
            ("review".to_string(), Evidence { mentions: HashMap::from([(key.into(), 5)]), ..Evidence::default() }),
        ]);
        let found = related(key, "feat/x", &[&sofia, &athens], &checkouts, &chats, &evidence);
        let order: Vec<&str> = found.iter().map(|r| r.chat_id.as_str()).collect();
        assert_eq!(
            order,
            vec!["athens-brancher", "sofia-opener", "athens-new", "standup"],
            "the chat that made the branch and still has it out can act at once, so it beats the opener elsewhere"
        );
        assert_eq!(found[0].reason, "Created or pushed its branch");
        assert_eq!(found[1].reason, "Opened this PR");
        assert_eq!(found[2].reason, "Its workspace has the branch checked out");
        assert_eq!(found[3].reason, "Mentions it 9 times");
        assert!(found[0].on_branch && !found[1].on_branch, "athens has it checked out, sofia does not");
        assert!(found[1].can_act && !found[3].can_act, "only workspace chats can push");

        // Forks of the opener carry its history; only the first opened it.
        let mut chats = chats;
        chats[1].created_at = 1;
        let mut fork = chat("sofia-fork", Some("sofia"), 60);
        fork.created_at = 2;
        chats.push(fork);
        let mut evidence = evidence;
        evidence.insert("sofia-fork".into(), evidence["sofia-opener"].clone());
        let found = related(key, "feat/x", &[&sofia, &athens], &checkouts, &chats, &evidence);
        let reason = |id: &str| found.iter().find(|r| r.chat_id == id).unwrap().reason.clone();
        assert_eq!(reason("sofia-opener"), "Opened this PR");
        assert_eq!(reason("sofia-fork"), "Fork of the chat that opened it");
        let order: Vec<&str> = found.iter().map(|r| r.chat_id.as_str()).collect();
        assert!(order.iter().position(|c| *c == "sofia-fork") < order.iter().position(|c| *c == "sofia-opener"), "the fork has more context, being newer");
    }

    #[test]
    fn an_agent_off_the_branch_is_told_to_check_it_out() {
        assert_eq!(checkout_first("feat/x", "feat/x"), "");
        let note = checkout_first("feat/x", "george/sofia");
        assert!(note.contains("git checkout feat/x") && note.contains("on `george/sofia`") && note.contains("stash"));
    }

    #[test]
    fn says_where_a_pull_request_stands() {
        let pr = json!({
            "isDraft": false, "mergeable": "MERGEABLE", "reviewDecision": "APPROVED",
            "latestOpinionatedReviews": { "nodes": [
                { "author": { "login": "bo" }, "state": "APPROVED" },
                { "author": { "login": "cy" }, "state": "COMMENTED" },
            ] },
            "reviewRequests": { "nodes": [{ "requestedReviewer": { "name": "hogql" } }] },
            "reviewThreads": { "nodes": [{ "isResolved": false }, { "isResolved": true }] },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
        });
        let s = state_of(&pr);
        assert_eq!((s["ci"].as_str(), s["unresolvedThreads"].as_u64(), s["ready"].as_bool()), (Some("passing"), Some(1), Some(true)));
        assert_eq!((s["approvedBy"].clone(), s["waitingOn"].clone()), (json!(["bo"]), json!(["hogql"])));

        let mut blocked = pr.clone();
        blocked["mergeable"] = json!("CONFLICTING");
        blocked["latestOpinionatedReviews"]["nodes"][1]["state"] = json!("CHANGES_REQUESTED");
        let s = state_of(&blocked);
        assert_eq!((s["conflicting"].as_bool(), s["ready"].as_bool()), (Some(true), Some(false)));
        assert_eq!(s["changesRequestedBy"], json!(["cy"]));
    }

    /// The real list, read-only, against a copy of the app's data in
    /// `PRODUCTOR_DATA_COPY`. Needs `gh` logged in.
    #[tokio::test]
    #[ignore]
    async fn lists_real_pull_requests_with_their_chats() {
        let dir = std::env::var("PRODUCTOR_DATA_COPY").unwrap();
        let app = tauri::test::mock_app();
        app.manage(AppState {
            store: std::sync::Mutex::new(crate::store::Store::load(dir.into())),
            agents: Default::default(),
            terminals: Default::default(),
            prs: Default::default(),
            problems: Default::default(),
        });
        let started = std::time::Instant::now();
        let prs = list(app.handle()).await.unwrap();
        println!("{} pull requests in {:?}", prs.len(), started.elapsed());
        for pr in prs.iter().filter(|p| p["repo"] == "posthog/posthog") {
            let s = &pr["state"];
            println!(
                "#{} {} [{}] | ci {} approved {} changes {} threads {} conflict {}",
                pr["number"], pr["title"].as_str().unwrap_or("").chars().take(45).collect::<String>(), pr["branch"].as_str().unwrap_or(""),
                s["ci"], s["approvedBy"], s["changesRequestedBy"], s["unresolvedThreads"], s["conflicting"]
            );
            for r in pr["related"].as_array().unwrap().iter().take(3) {
                println!(
                    "    -> {} ({}) [{}]{}",
                    r["title"].as_str().unwrap_or(""),
                    r["workspaceName"].as_str().unwrap_or("quick chat"),
                    r["reason"].as_str().unwrap_or(""),
                    if r["onBranch"] == true { " ON BRANCH" } else { "" }
                );
            }
        }
        let again = std::time::Instant::now();
        list(app.handle()).await.unwrap();
        println!("second listing in {:?}", again.elapsed());
    }
}
