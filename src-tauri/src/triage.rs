//! Triage of the inbox: a quick read of every pull request waiting on the
//! user's review, so they can see at a glance what each one does, how soon
//! it deserves their attention and why, and start the reviews worth running.
//!
//! Each pull request is read on its own, from what GitHub says about it and
//! its diff, by a model with no tools. Nothing is posted anywhere. A triage
//! is kept until the pull request changes, and the next run reads it again.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::store::{InboxItem, Triage};
use crate::{now_ms, AppState};

/// How the user's review requests are prioritised until they write their
/// own rules.
pub const DEFAULT_RULES: &str = "Review now: asked of me by name and small enough to get through quickly, \
re-requests after I already reviewed, or anything someone is blocked on (a fix for something broken, \
a hotfix, a release, a pull request others are stacked on), and anything people asked for in Slack, which they \
raise when they need it soon.\n\
Review today: ordinary features and fixes asked of me or my team that are ready for review.\n\
Can wait: big or exploratory changes and refactors no one is waiting on, and team requests others on the team \
are likely to pick up.\n\
Probably skip: drafts, failing checks or merge conflicts (the author has work to do first), already approved \
by someone else on a team request, and bot dependency bumps.\n\
When I was only asked because my team owns a small part of a change someone else has already approved, judge \
priority and effort on that part alone.";

/// How many pull requests are read at once.
const AT_ONCE: usize = 4;
/// How much of a diff the model sees. The list of files and their sizes
/// covers the rest.
const DIFF_CHARS: usize = 60_000;
const MODEL: &str = "sonnet";

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Whether an item wants triage: it has none, the last attempt failed, or
/// the pull request has changed since.
fn wanted(item: &InboxItem, again: bool) -> bool {
    if item.kind != "review_request" || item.dismissed || item.number <= 0 || item.repo.is_empty() {
        return false;
    }
    match &item.triage {
        None => true,
        Some(t) if t.status == "running" => false,
        Some(t) => again || t.status == "failed" || t.seen_update != item.updated_at,
    }
}

/// A triage the app was quit part way through is forgotten, so the next
/// run picks it up.
pub fn forget_interrupted(inbox: &mut [InboxItem]) {
    for item in inbox.iter_mut() {
        if item.triage.as_ref().is_some_and(|t| t.status == "running") {
            item.triage = None;
        }
    }
}

/// Starts triaging every item that wants it and returns how many that is.
pub fn start<R: Runtime>(app: &AppHandle<R>, again: bool) -> Result<usize, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("Triage is already running.".into());
    }
    let state = app.state::<AppState>();
    let queue: VecDeque<String> = {
        let mut store = state.store.lock().unwrap();
        let mut queue = VecDeque::new();
        for item in store.data.inbox.iter_mut().filter(|i| wanted(i, again)) {
            // What was there stays on show while it is read again.
            let mut running = item.triage.clone().unwrap_or_default();
            running.status = "running".into();
            running.error.clear();
            item.triage = Some(running);
            queue.push_back(item.id.clone());
        }
        if let Err(e) = store.save() {
            RUNNING.store(false, Ordering::SeqCst);
            return Err(e);
        }
        queue
    };
    let count = queue.len();
    if count == 0 {
        RUNNING.store(false, Ordering::SeqCst);
        return Ok(0);
    }
    let _ = app.emit("inbox-changed", json!({ "notify": [] }));

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let me = gh_json(&["api", "user"]).await.ok().and_then(|u| u["login"].as_str().map(String::from)).unwrap_or_default();
        let queue = Arc::new(Mutex::new(queue));
        let workers: Vec<_> = (0..AT_ONCE.min(count))
            .map(|_| {
                let (app, queue, me) = (app.clone(), queue.clone(), me.clone());
                tauri::async_runtime::spawn(async move {
                    loop {
                        let Some(id) = queue.lock().unwrap().pop_front() else { break };
                        triage_one(&app, &id, &me).await;
                    }
                })
            })
            .collect();
        for worker in workers {
            let _ = worker.await;
        }
        RUNNING.store(false, Ordering::SeqCst);
        let _ = app.emit("inbox-changed", json!({ "notify": [] }));
    });
    Ok(count)
}

async fn triage_one<R: Runtime>(app: &AppHandle<R>, item_id: &str, me: &str) {
    let state = app.state::<AppState>();
    let (item, rules, use_api_key) = {
        let store = state.store.lock().unwrap();
        let Some(item) = store.data.inbox.iter().find(|i| i.id == item_id).cloned() else { return };
        let settings = &store.data.settings;
        let rules = match settings.triage_rules.trim() {
            "" => DEFAULT_RULES.to_string(),
            rules => rules.to_string(),
        };
        (item, rules, settings.use_api_key)
    };
    let outcome = async {
        let facts = gather(&item, me).await?;
        let answer = crate::naming::ask_model(&prompt(&rules, &facts), MODEL, use_api_key, Duration::from_secs(240)).await?;
        parse(&answer).ok_or_else(|| format!("Could not make sense of the answer: {}", answer.chars().take(200).collect::<String>()))
    }
    .await;

    {
        let mut store = state.store.lock().unwrap();
        let Some(stored) = store.data.inbox.iter_mut().find(|i| i.id == item_id) else { return };
        let previous = stored.triage.clone().unwrap_or_default();
        stored.triage = Some(match outcome {
            Ok(mut triage) => {
                triage.seen_update = item.updated_at.clone();
                triage.at = now_ms();
                triage
            }
            // A failed attempt keeps what the last good one said.
            Err(error) => Triage { status: "failed".into(), error: error.chars().take(300).collect(), ..previous },
        });
        let _ = store.save();
    }
    let _ = app.emit("inbox-changed", json!({ "notify": [] }));
}

/// What GitHub says about the pull request, written out for the model.
async fn gather(item: &InboxItem, me: &str) -> Result<String, String> {
    let number = item.number.to_string();
    let fields = "title,body,author,isDraft,additions,deletions,changedFiles,files,labels,reviewDecision,\
                  latestReviews,statusCheckRollup,createdAt,baseRefName,headRefName,mergeable,comments";
    let pr = gh_json(&["pr", "view", &number, "--repo", &item.repo, "--json", fields]).await?;
    // A diff too big for GitHub to serve is not worth failing over; the
    // file list still shows the shape of the change.
    let diff = gh_text(&["pr", "diff", &number, "--repo", &item.repo]).await.unwrap_or_else(|e| format!("(diff unavailable: {e})"));
    let files: Vec<String> = pr["files"].as_array().into_iter().flatten().filter_map(|f| f["path"].as_str().map(String::from)).collect();
    let author = pr["author"]["login"].as_str().unwrap_or(&item.author);
    let ownership = crate::ownership::compute(&item.repo, pr["baseRefName"].as_str().unwrap_or(""), author, &files, &pr["latestReviews"])
        .await
        .map(|o| o.facts());
    Ok(describe(item, &pr, &diff, me, ownership.as_deref()))
}

fn describe(item: &InboxItem, pr: &Value, diff: &str, me: &str, ownership: Option<&str>) -> String {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut out = String::new();
    let mut line = |s: String| {
        out.push_str(&s);
        out.push('\n');
    };
    line(format!("Pull request: {} #{} \"{}\"", item.repo, item.number, text(&pr["title"])));
    line(format!("Author: {}", text(&pr["author"]["login"]).if_empty(&item.author)));
    if !me.is_empty() {
        line(format!("The reviewer (the user) is: {me}"));
    }
    line(format!(
        "Review asked of: {}",
        if item.direct {
            "the user by name".to_string()
        } else if item.teams.is_empty() {
            "one of the user's teams".to_string()
        } else {
            format!("the user's team(s) {}", item.teams.join(", "))
        }
    ));
    if let Some(note) = crate::inbox::slack_note(item) {
        line(note);
    }
    line(format!("Opened: {}; last updated: {}", text(&pr["createdAt"]), item.updated_at));
    line(format!("Branch: {} into {}", text(&pr["headRefName"]), text(&pr["baseRefName"])));
    if pr["isDraft"] == true {
        line("Draft: yes".into());
    }
    let labels: Vec<String> = pr["labels"].as_array().into_iter().flatten().map(|l| text(&l["name"])).collect();
    if !labels.is_empty() {
        line(format!("Labels: {}", labels.join(", ")));
    }
    line(format!(
        "Size: +{} -{} across {} files",
        pr["additions"].as_i64().unwrap_or(0),
        pr["deletions"].as_i64().unwrap_or(0),
        pr["changedFiles"].as_i64().unwrap_or(0)
    ));
    line(format!("Mergeable: {}", text(&pr["mergeable"]).to_lowercase()));
    line(format!("Review decision so far: {}", text(&pr["reviewDecision"]).to_lowercase().if_empty("none")));
    let reviews: Vec<String> = pr["latestReviews"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| format!("{} {}", text(&r["author"]["login"]), text(&r["state"]).to_lowercase()))
        .collect();
    if !reviews.is_empty() {
        line(format!("Latest reviews: {}", reviews.join(", ")));
    }
    line(format!("Checks: {}", checks(&pr["statusCheckRollup"])));
    if let Some(ownership) = ownership {
        line(ownership.to_string());
    }
    let comments = pr["comments"].as_array().map_or(0, Vec::len);
    if comments > 0 {
        line(format!("Conversation comments: {comments}"));
        for c in pr["comments"].as_array().into_iter().flatten().rev().take(3).collect::<Vec<_>>().into_iter().rev() {
            line(format!("  {}: {}", text(&c["author"]["login"]), clip(&text(&c["body"]), 400).replace('\n', " ")));
        }
    }
    line(String::new());
    line("Files changed:".into());
    for f in pr["files"].as_array().into_iter().flatten().take(150) {
        line(format!("  {} (+{} -{})", text(&f["path"]), f["additions"].as_i64().unwrap_or(0), f["deletions"].as_i64().unwrap_or(0)));
    }
    line(String::new());
    line("Description:".into());
    line(clip(&text(&pr["body"]), 4000).if_empty("(none)"));
    line(String::new());
    let shown = clip(diff, DIFF_CHARS);
    line(if shown.len() < diff.len() { format!("Diff (first {DIFF_CHARS} characters):") } else { "Diff:".into() });
    line(shown);
    out
}

/// The state of a pull request's checks in a few words.
fn checks(rollup: &Value) -> String {
    let (mut passed, mut failed, mut pending) = (0, Vec::new(), 0);
    for check in rollup.as_array().into_iter().flatten() {
        // Check runs report a status and conclusion; commit statuses a state.
        let conclusion = check["conclusion"].as_str().or(check["state"].as_str()).unwrap_or("").to_uppercase();
        let name = check["name"].as_str().or(check["context"].as_str()).unwrap_or("check");
        match conclusion.as_str() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => passed += 1,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => failed.push(name.to_string()),
            _ => pending += 1,
        }
    }
    if passed + failed.len() + pending == 0 {
        return "none reported".into();
    }
    let mut parts = vec![format!("{passed} passed")];
    if !failed.is_empty() {
        failed.truncate(8);
        parts.push(format!("{} failing ({})", failed.len(), failed.join(", ")));
    }
    if pending > 0 {
        parts.push(format!("{pending} pending"));
    }
    parts.join(", ")
}

fn prompt(rules: &str, facts: &str) -> String {
    format!(
        "You are triaging a pull request in a developer's review queue. They will read your note in a list \
         of all their review requests, decide which reviews to run, and come back to the rest later. You are \
         not reviewing it: do not hunt for bugs or judge the code, just work out what it does and how soon it \
         deserves their review.\n\n\
         Their triage rules:\n{rules}\n\n\
         Reply with one JSON object and nothing else:\n\
         {{\"priority\": \"now\" | \"today\" | \"later\" | \"skip\", \
         \"effort\": \"quick\" | \"moderate\" | \"deep\", \
         \"summary\": \"what the pull request does and why, in one or two plain sentences for someone who has not seen it\", \
         \"reason\": \"one short sentence on why it has this priority, naming the deciding facts\"}}\n\n\
         priority: now = review it first; today = review it today; later = can wait; skip = probably not theirs to review now.\n\
         effort: quick = a few minutes; moderate = a focused sitting; deep = needs real time and context.\n\n\
         The pull request:\n\n{facts}"
    )
}

/// The model's answer as a triage, if it gave a usable one.
fn parse(answer: &str) -> Option<Triage> {
    let start = answer.find('{')?;
    let end = answer.rfind('}')?;
    let value: Value = serde_json::from_str(answer.get(start..=end)?).ok()?;
    let pick = |key: &str, allowed: &[&str]| {
        let v = value[key].as_str()?.trim().to_lowercase();
        allowed.contains(&v.as_str()).then_some(v)
    };
    let priority = pick("priority", &["now", "today", "later", "skip"])?;
    let effort = pick("effort", &["quick", "moderate", "deep"]).unwrap_or_else(|| "moderate".into());
    let summary = value["summary"].as_str()?.trim().to_string();
    if summary.is_empty() {
        return None;
    }
    Some(Triage {
        status: "done".into(),
        priority,
        effort,
        summary: clip(&summary, 600),
        reason: clip(value["reason"].as_str().unwrap_or("").trim(), 400),
        ..Triage::default()
    })
}

fn clip(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => text[..at].to_string(),
        None => text.to_string(),
    }
}

trait IfEmpty {
    fn if_empty(self, fallback: &str) -> String;
}

impl IfEmpty for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.trim().is_empty() { fallback.to_string() } else { self }
    }
}

pub(crate) async fn gh_output(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new("gh");
    command.args(args).current_dir(std::env::temp_dir()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .map_err(|_| "GitHub took too long to answer.".to_string())?
        .map_err(|e| format!("Could not run the GitHub CLI (gh): {e}"))?;
    if !output.status.success() {
        return Err(format!("GitHub: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

pub(crate) async fn gh_json(args: &[&str]) -> Result<Value, String> {
    serde_json::from_slice(&gh_output(args).await?).map_err(|e| e.to_string())
}

async fn gh_text(args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&gh_output(args).await?).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(triage: Option<Triage>) -> InboxItem {
        InboxItem {
            kind: "review_request".into(),
            repo: "o/r".into(),
            number: 7,
            updated_at: "2026-11-30T10:00:00Z".into(),
            triage,
            ..InboxItem::default()
        }
    }

    #[test]
    fn only_untriaged_failed_or_changed_requests_are_read_again() {
        let done = |seen: &str| Some(Triage { status: "done".into(), seen_update: seen.into(), ..Triage::default() });
        assert!(wanted(&item(None), false));
        assert!(!wanted(&item(done("2026-11-30T10:00:00Z")), false));
        assert!(wanted(&item(done("2026-11-30T10:00:00Z")), true), "unless asked to do them all again");
        assert!(wanted(&item(done("2026-11-29T10:00:00Z")), false), "the pull request changed since");
        assert!(wanted(&item(Some(Triage { status: "failed".into(), ..Triage::default() })), false));
        assert!(!wanted(&item(Some(Triage { status: "running".into(), ..Triage::default() })), true));
        assert!(!wanted(&InboxItem { dismissed: true, ..item(None) }, false));
        assert!(!wanted(&InboxItem { number: 0, ..item(None) }, false), "a link review has no one pull request");

        let mut inbox = vec![item(Some(Triage { status: "running".into(), ..Triage::default() })), item(done("x"))];
        forget_interrupted(&mut inbox);
        assert!(inbox[0].triage.is_none() && inbox[1].triage.is_some());
    }

    #[test]
    fn answers_are_parsed_into_triages() {
        let answer = "Here you go:\n```json\n{\"priority\": \"Now\", \"effort\": \"quick\", \"summary\": \"Stops the login loop.\", \"reason\": \"Asked of you; 20 lines.\"}\n```";
        let triage = parse(answer).unwrap();
        assert_eq!(
            (triage.status.as_str(), triage.priority.as_str(), triage.effort.as_str(), triage.summary.as_str(), triage.reason.as_str()),
            ("done", "now", "quick", "Stops the login loop.", "Asked of you; 20 lines.")
        );
        assert_eq!(parse("{\"priority\": \"urgent\", \"summary\": \"x\"}"), None, "an unknown priority");
        assert_eq!(parse("{\"priority\": \"skip\", \"summary\": \"\"}"), None, "no summary");
        assert_eq!(parse("{\"priority\": \"skip\", \"summary\": \"Bumps a dependency.\"}").unwrap().effort, "moderate");
        assert_eq!(parse("I could not tell."), None);
    }

    #[test]
    fn checks_are_counted() {
        let rollup = json!([
            { "name": "Lint", "conclusion": "SUCCESS" },
            { "name": "Tests", "conclusion": "FAILURE" },
            { "context": "deploy", "state": "PENDING" },
            { "name": "Docs", "conclusion": "SKIPPED" },
        ]);
        assert_eq!(checks(&rollup), "2 passed, 1 failing (Tests), 1 pending");
        assert_eq!(checks(&json!([])), "none reported");
    }

    #[test]
    fn the_model_sees_who_asked_and_what_changed() {
        let pr = json!({
            "title": "Fix login", "author": { "login": "ann" }, "isDraft": true, "additions": 20, "deletions": 3,
            "changedFiles": 1, "files": [{ "path": "auth.py", "additions": 20, "deletions": 3 }],
            "labels": [{ "name": "bug" }], "reviewDecision": "REVIEW_REQUIRED", "mergeable": "MERGEABLE",
            "latestReviews": [{ "author": { "login": "bo" }, "state": "APPROVED" }], "body": "Fixes the loop.",
        });
        let mut it = item(None);
        it.teams = vec!["hogql".into()];
        let text = describe(&it, &pr, &"x".repeat(DIFF_CHARS + 10), "george", Some("Code ownership: only 1 of the 9 changed files."));
        for wanted in ["o/r #7 \"Fix login\"", "Author: ann", "is: george", "team(s) hogql", "Draft: yes", "Labels: bug", "+20 -3 across 1 files", "bo approved", "only 1 of the 9", "auth.py (+20 -3)", "Fixes the loop.", "Diff (first"] {
            assert!(text.contains(wanted), "missing {wanted:?} in:\n{text}");
        }
    }

    /// Triage of a real pull request, read-only. Needs `gh` and `claude`
    /// logged in. `PRODUCTOR_TRIAGE_PR=owner/name#123`.
    #[tokio::test]
    #[ignore]
    async fn triages_a_real_pull_request() {
        let target = std::env::var("PRODUCTOR_TRIAGE_PR").unwrap_or("PostHog/posthog#1".into());
        let (repo, number) = target.split_once('#').unwrap();
        let it = InboxItem { repo: repo.into(), number: number.parse().unwrap(), direct: true, ..item(None) };
        let facts = gather(&it, "").await.unwrap();
        let answer = crate::naming::ask_model(&prompt(DEFAULT_RULES, &facts), MODEL, false, Duration::from_secs(240)).await.unwrap();
        println!("{answer}");
        println!("{:?}", parse(&answer).unwrap());
    }
}
