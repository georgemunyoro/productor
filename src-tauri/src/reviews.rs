//! Reviewing other people's pull requests the way the user does it: by
//! their own standing rules ("blockers only, approve if there are none"),
//! started from any link they paste, a pull request or a Slack thread that
//! points at some, and posted to GitHub in one step.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::process::Command;

use crate::store::{Chat, InboxItem, Settings};
use crate::{agent, inbox, now_ms, AppState};

/// What the user's review rules say until they write their own: what they
/// kept asking agents for in so many words.
pub const DEFAULT_RULES: &str = "Only raise blockers: bugs, data loss, security holes, broken behaviour \
or a change that does not do what it says. No nits, style or naming comments.\n\
If there are no blockers, approve.\n\
If there are blockers, comment on each one on its line, in a draft review I can look over before it goes out.";

/// Marks the block an agent's review is written in, which the app lays out
/// as a page instead of showing as text.
pub const FENCE: &str = "```productor-review";

/// The standing instruction every agent gets, so asking for a review in any
/// chat follows the user's rules.
pub fn standing_prompt(settings: &Settings) -> String {
    let posting = if settings.review_auto_post {
        "post it to GitHub as the rules say"
    } else {
        "show it to them and post nothing to GitHub until they say so, unless they have told you to post"
    };
    format!(
        "When the user asks you to review a pull request, follow their review rules, then {posting}:\n{}",
        rules(settings)
    )
}

/// Puts a new review chat on the agent and model the user reviews with.
pub fn assign_reviewer(chat: &mut Chat, settings: &Settings) {
    if matches!(settings.review_agent.as_str(), "codex" | "antigravity") {
        chat.agent = settings.review_agent.clone();
    }
    let model = settings.review_model.trim();
    if !model.is_empty() {
        chat.model = Some(model.to_string());
    }
}

fn rules(settings: &Settings) -> &str {
    match settings.review_rules.trim() {
        "" => DEFAULT_RULES,
        rules => rules,
    }
}

/// What is being reviewed.
pub enum Subject<'a> {
    /// One pull request.
    /// `context` is what the app knows of why the user was asked, such as
    /// which of its files they own; it may be empty.
    Pr { repo: &'a str, number: i64, title: &'a str, url: &'a str, context: &'a str },
    /// A link to something that points at pull requests: a Slack thread, an
    /// issue, a doc.
    Link(&'a str),
}

/// The instructions for a review chat.
pub fn prompt(subject: &Subject, settings: &Settings) -> String {
    let intro = match subject {
        Subject::Pr { repo, number, title, url, context } => {
            let context = if context.is_empty() { String::new() } else { format!("\n\n{context}") };
            format!("Review pull request #{number} in {repo} for me: {title}\n{url}{context}\n\nOne block for it, at the end.")
        }
        Subject::Link(url) => format!(
            "Review the pull requests this points at for me: {url}\n\n\
             Read it first with your connected tools (Slack, GitHub and so on) and work out which pull requests \
             I am being asked to review. If there are several, review each, and write one block per pull request, \
             one after another at the end. If you cannot find any, say so plainly and write no block."
        ),
    };
    let posting = if settings.review_auto_post {
        "When a review is done, post it to GitHub yourself exactly as its `post` says, then set `\"posted\": true`. \
         For \"approve\" with no comments, `gh pr review <number> --repo <repo> --approve` (with `--body` if there \
         is one). Otherwise send the review with `gh api repos/<repo>/pulls/<number>/reviews --method POST --input -` \
         and this JSON: {\"body\": ..., \"event\": \"APPROVE\" | \"REQUEST_CHANGES\" | \"COMMENT\", \"comments\": \
         [{\"path\": ..., \"line\": ..., \"side\": \"RIGHT\", \"body\": ...}]}, leaving out `event` for \"pending\", \
         which makes a draft review for me to submit. If posting fails, say why and leave `posted` false."
    } else {
        "Do not post anything to GitHub: I read the review here and post it with one click. Set `\"posted\": false`."
    };
    format!(
        "{intro}\n\n\
         Follow my review rules:\n{rules}\n\n\
         How to work: you are in a read-only checkout of the repository on its default branch. Read a pull request \
         with `gh pr view <number> --repo <repo>` and `gh pr diff <number> --repo <repo>`, and the surrounding code \
         here to judge it in context. To see a file as the pull request has it, run \
         `git fetch origin pull/<number>/head` and then `git show FETCH_HEAD:<path>`.\n\n\
         {posting}\n\n\
         Write for a reader who has not opened the diff and may never have seen this part of the codebase. Use \
         plain words and short sentences. Never mention a function, class, flag or file without saying what it is \
         for. Prefer a concrete example (\"a user who does X sees Y\") to an abstract description.\n\n\
         {format}",
        rules = rules(settings),
        format = block_format(),
    )
}

/// The review blocks in an agent's message, in order.
pub fn blocks(reply: &str) -> Vec<Value> {
    reply
        .match_indices(FENCE)
        .filter_map(|(at, _)| {
            // Read one JSON value and ignore the closing fence after it.
            let body = &reply[at + FENCE.len()..];
            serde_json::Deserializer::from_str(body).into_iter::<Value>().next()?.ok()
        })
        .filter(Value::is_object)
        .collect()
}

/// How a review is written so the app can lay it out and post it.
fn block_format() -> String {
    format!(
        "End with one line of prose, then each review as a block in exactly this form, with nothing after the last. \
         Do not also write the review out as prose.\n\n\
         {FENCE}\n\
         {{\n\
         \x20 \"repo\": \"owner/name\",\n\
         \x20 \"number\": 123,\n\
         \x20 \"title\": \"The pull request's title\",\n\
         \x20 \"background\": \"What this part of the product or codebase does and how it worked before, so the change makes sense. 2-4 sentences.\",\n\
         \x20 \"change\": \"What the pull request changes and why, in 2-4 sentences.\",\n\
         \x20 \"walkthrough\": [{{\"path\": \"file/path\", \"what\": \"One sentence on what changed in this file.\"}}],\n\
         \x20 \"findings\": [{{\n\
         \x20   \"severity\": \"bug | risk | question | nit\",\n\
         \x20   \"title\": \"The problem in one plain sentence\",\n\
         \x20   \"path\": \"file/path\",\n\
         \x20   \"line\": 123,\n\
         \x20   \"code\": \"The few lines in question, copied from the pull request's version\",\n\
         \x20   \"explanation\": \"What goes wrong, when, and who notices, with a concrete example.\",\n\
         \x20   \"suggestion\": \"What to do about it. Leave empty for a question.\"\n\
         \x20 }}],\n\
         \x20 \"verdict\": \"approve | request_changes | comment\",\n\
         \x20 \"reason\": \"One sentence on why.\",\n\
         \x20 \"post\": {{\n\
         \x20   \"verdict\": \"approve | request_changes | comment | pending\",\n\
         \x20   \"body\": \"The overall comment to post, written as I would to the author. Often empty for an approval.\",\n\
         \x20   \"comments\": [{{\"path\": \"file/path\", \"line\": 123, \"body\": \"The comment for that line, as I would write it.\"}}]\n\
         \x20 }},\n\
         \x20 \"posted\": false\n\
         }}\n\
         ```\n\n\
         `findings` is everything you noticed; `post` is what my rules say to send, which may be less. `line` is the \
         line in the pull request's version of the file, and must be a line the diff shows. \"pending\" is a draft \
         review. Each block must be valid JSON; text fields may use Markdown. If I ask follow-up questions, answer in \
         ordinary prose."
    )
}

/// A reminder sent with a message asking for a review in any chat. A
/// conversation keeps the instructions it started with, so one that began
/// before the rules (or before they last changed) would not know them.
pub fn note_for(message: &str, settings: &Settings) -> Option<String> {
    // The app's own review requests already carry the instructions.
    if message.contains(FENCE) {
        return None;
    }
    let lower = message.to_lowercase();
    let pointer = ["github.com/", "slack.com/archives", "pull request", " pr ", " prs", "#"].iter().any(|p| lower.contains(p))
        || lower.starts_with("pr ");
    (lower.contains("review") && pointer).then(|| format!("{}\n\n{}", standing_prompt(settings), block_format()))
}

/// A comment on one line of a pull request.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct LineComment {
    pub path: String,
    pub line: u64,
    pub body: String,
}

/// The review as GitHub's API takes it. "pending" leaves the event out,
/// which makes a draft the user submits themselves.
fn payload(head_sha: &str, verdict: &str, body: &str, comments: &[LineComment]) -> Result<Value, String> {
    let event = match verdict {
        "approve" => Some("APPROVE"),
        "request_changes" => Some("REQUEST_CHANGES"),
        "comment" => Some("COMMENT"),
        "pending" => None,
        other => return Err(format!("unknown verdict: {other}")),
    };
    if !matches!(event, Some("APPROVE") | None) && body.trim().is_empty() && comments.is_empty() {
        return Err("Write a comment, or comment on a line, before posting.".into());
    }
    let lines: Vec<Value> = comments
        .iter()
        .filter(|c| !c.body.trim().is_empty())
        .map(|c| json!({ "path": c.path, "line": c.line, "side": "RIGHT", "body": c.body }))
        .collect();
    let mut review = json!({ "commit_id": head_sha, "body": body, "comments": lines });
    if let Some(event) = event {
        review["event"] = json!(event);
    }
    Ok(review)
}

async fn gh(args: &[&str], input: Option<&str>) -> Result<Value, String> {
    use tokio::io::AsyncWriteExt;
    let mut child = Command::new("gh")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not run the GitHub CLI (gh): {e}"))?;
    let mut stdin = child.stdin.take().ok_or("gh has no stdin")?;
    if let Some(input) = input {
        stdin.write_all(input.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .map_err(|_| "GitHub took too long to answer.".to_string())?
        .map_err(|e| e.to_string())?;
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    if !output.status.success() {
        // GitHub explains refusals (a line outside the diff, say) in the body.
        let reason = reply["errors"][0].as_str().or(reply["message"].as_str()).map(String::from);
        return Err(format!("GitHub: {}", reason.unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).trim().to_string())));
    }
    Ok(reply)
}

/// Posts a review to a pull request, and notes in the chat that it went out
/// so the review page can say so.
pub async fn post<R: Runtime>(
    app: &AppHandle<R>,
    chat_id: &str,
    repo: &str,
    number: i64,
    verdict: &str,
    body: &str,
    comments: &[LineComment],
) -> Result<(), String> {
    let pr = gh(&["api", &format!("repos/{repo}/pulls/{number}")], None).await?;
    let head = pr["head"]["sha"].as_str().ok_or("GitHub did not say which commit the pull request is on.")?;
    let review = payload(head, verdict, body, comments)?;
    gh(&["api", "--method", "POST", &format!("repos/{repo}/pulls/{number}/reviews"), "--input", "-"], Some(&review.to_string())).await?;
    agent::record(app, chat_id, &json!({ "type": "productor_review_posted", "repo": repo, "number": number, "verdict": verdict, "ts": now_ms() }));
    Ok(())
}

/// Pull requests named by GitHub links in some text, as (`owner/name`, number),
/// each once.
pub fn pull_requests_in(text: &str) -> Vec<(String, i64)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("github.com/") {
        let rest = &text[at + "github.com/".len()..];
        let parts: Vec<&str> = rest.splitn(5, '/').collect();
        if parts.len() < 4 || parts[2] != "pull" {
            continue;
        }
        let digits: String = parts[3].chars().take_while(char::is_ascii_digit).collect();
        if let Ok(number) = digits.parse::<i64>() {
            let pr = (format!("{}/{}", parts[0], parts[1]).to_lowercase(), number);
            if !found.contains(&pr) {
                found.push(pr);
            }
        }
    }
    found
}

/// Links in some text, in order.
fn links_in(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .filter_map(|word| word.find("https://").map(|at| word[at..].trim_end_matches(|c: char| matches!(c, ')' | '>' | ',' | '.' | ']'))))
        .collect()
}

/// Starts reviews for what some pasted text points at: one chat per GitHub
/// pull request link, and one per other link (a Slack thread, say), in which
/// the agent finds the pull requests itself. `repo_id` is the repository to
/// read code from when a link does not say. Returns the chats' ids.
pub async fn start_from_text<R: Runtime>(app: &AppHandle<R>, text: &str, repo_id: Option<&str>) -> Result<Vec<String>, String> {
    let prs = pull_requests_in(text);
    let others: Vec<&str> = links_in(text).into_iter().filter(|l| !l.contains("github.com/") || pull_requests_in(l).is_empty()).collect();
    if prs.is_empty() && others.is_empty() {
        return Err("Paste a link to a pull request, or to a Slack thread that points at some.".into());
    }
    let mut chats = Vec::new();
    let mut problems = Vec::new();
    for (repo, number) in prs {
        match review_pr(app, &repo, number).await {
            Ok(chat) => chats.push(chat),
            Err(e) => problems.push(format!("#{number}: {e}")),
        }
    }
    for link in others {
        match review_link(app, link, repo_id).await {
            Ok(chat) => chats.push(chat),
            Err(e) => problems.push(e),
        }
    }
    if chats.is_empty() {
        return Err(problems.join("\n"));
    }
    if !problems.is_empty() {
        for chat in &chats {
            agent::notice(app, chat, &format!("Some links could not be reviewed: {}", problems.join("; ")));
        }
    }
    Ok(chats)
}

/// Reviews one pull request through its inbox item, making one if the
/// review was not asked for through GitHub.
async fn review_pr<R: Runtime>(app: &AppHandle<R>, repo: &str, number: i64) -> Result<String, String> {
    let key = format!("rr:{repo}#{number}");
    let existing = {
        let state = app.state::<AppState>();
        let store = state.store.lock().unwrap();
        store.data.inbox.iter().find(|i| i.key == key).map(|i| i.id.clone())
    };
    let item_id = match existing {
        Some(id) => id,
        None => {
            let pr = gh(&["api", &format!("repos/{repo}/pulls/{number}")], None).await?;
            let item = InboxItem {
                id: uuid::Uuid::new_v4().to_string(),
                kind: "review_request".into(),
                key,
                repo: repo.to_string(),
                number,
                title: pr["title"].as_str().unwrap_or("").to_string(),
                author: pr["user"]["login"].as_str().unwrap_or("").to_string(),
                url: pr["html_url"].as_str().unwrap_or("").to_string(),
                status: "new".into(),
                created_at: now_ms(),
                updated_at: pr["updated_at"].as_str().unwrap_or("").to_string(),
                read: true,
                direct: true,
                source: "link".into(),
                ..InboxItem::default()
            };
            let id = item.id.clone();
            let state = app.state::<AppState>();
            let mut store = state.store.lock().unwrap();
            store.data.inbox.push(item);
            store.save()?;
            id
        }
    };
    inbox::start_review(app, &item_id).await
}

/// Reviews whatever pull requests a link points at, in one chat, listed
/// under reviews like any other.
async fn review_link<R: Runtime>(app: &AppHandle<R>, link: &str, repo_id: Option<&str>) -> Result<String, String> {
    let repo_id = match repo_id {
        Some(id) => id.to_string(),
        None => app.state::<AppState>().store.lock().unwrap().data.repos.first().map(|r| r.id.clone()).ok_or("Add a repository first.")?,
    };
    let mut chat = crate::make_quick_chat(app, &repo_id).await?;
    assign_reviewer(&mut chat, &app.state::<AppState>().store.lock().unwrap().data.settings);
    let host = link.trim_start_matches("https://").split('/').next().unwrap_or("");
    let place = if host.ends_with("slack.com") { "a Slack thread" } else { host };
    chat.title = Some(format!("Review from {place}"));
    // Renamed after the pull requests once the agent has found them.
    chat.auto_title = true;
    let item = InboxItem {
        id: uuid::Uuid::new_v4().to_string(),
        kind: "review_request".into(),
        key: format!("rl:{}", chat.id),
        title: format!("Pull requests from {place}"),
        url: link.to_string(),
        chat_id: Some(chat.id.clone()),
        status: "running".into(),
        created_at: now_ms(),
        read: true,
        direct: true,
        source: "link".into(),
        ..InboxItem::default()
    };
    chat.inbox_id = Some(item.id.clone());
    let settings = {
        let state = app.state::<AppState>();
        let mut store = state.store.lock().unwrap();
        if let Some(stored) = store.chat_mut(&chat.id) {
            *stored = chat.clone();
        }
        store.data.inbox.push(item);
        store.save()?;
        store.data.settings.clone()
    };
    let _ = app.emit("inbox-changed", json!({ "notify": [] }));
    agent::send_message(app, &chat.id, &prompt(&Subject::Link(link), &settings))?;
    Ok(chat.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_text_is_read_for_pull_requests_and_other_links() {
        let text = "review these https://github.com/PostHog/posthog/pull/130046/changes and \
                    https://github.com/posthog/posthog/pull/130046, plus https://github.com/o/r/pull/7#discussion_r1 \
                    and see https://posthog.slack.com/archives/C0BT25DLQQ0/p1793973624503919.";
        assert_eq!(pull_requests_in(text), [("posthog/posthog".to_string(), 130046), ("o/r".to_string(), 7)]);
        let links = links_in(text);
        assert_eq!(links.last(), Some(&"https://posthog.slack.com/archives/C0BT25DLQQ0/p1793973624503919"));
        assert!(pull_requests_in("https://github.com/o/r/issues/7").is_empty());
    }

    #[test]
    fn reviews_are_posted_as_the_verdict_says() {
        let comment = LineComment { path: "a.rs".into(), line: 3, body: "This drops rows.".into() };
        let draft = payload("sha", "pending", "", std::slice::from_ref(&comment)).unwrap();
        assert!(draft.get("event").is_none(), "a draft has no event");
        assert_eq!(draft["comments"][0]["side"], "RIGHT");
        assert_eq!(payload("sha", "approve", "", &[]).unwrap()["event"], "APPROVE");
        assert!(payload("sha", "request_changes", " ", &[]).is_err());
        assert!(payload("sha", "shrug", "", &[]).is_err());
    }

    #[test]
    fn reviews_run_on_the_chosen_agent_and_model() {
        let mut settings = Settings::default();
        let mut chat = Chat::new(None, Some("r".into()), Some("/x".into()));
        assign_reviewer(&mut chat, &settings);
        assert_eq!((chat.agent.as_str(), chat.model.as_deref()), ("claude", None), "Claude, on its own default, unless told otherwise");
        settings.review_agent = "antigravity".into();
        settings.review_model = " gemini-4-neon-high ".into();
        assign_reviewer(&mut chat, &settings);
        assert_eq!((chat.agent.as_str(), chat.model.as_deref()), ("antigravity", Some("gemini-4-neon-high")));
        settings.review_agent = "nonsense".into();
        let mut other = Chat::new(None, Some("r".into()), Some("/x".into()));
        assign_reviewer(&mut other, &settings);
        assert_eq!(other.agent, "claude");
    }

    #[test]
    fn prompts_carry_the_rules_and_the_posting_choice() {
        let mut settings = Settings::default();
        let pr = Subject::Pr { repo: "o/r", number: 7, title: "Fix", url: "https://github.com/o/r/pull/7", context: "Context: only these 2 files are mine." };
        let asked = prompt(&pr, &settings);
        assert!(asked.contains(DEFAULT_RULES) && asked.contains("Do not post anything") && asked.contains(FENCE));
        assert!(asked.contains("pull/7\n\nContext: only these 2 files are mine."), "the context follows the link");
        settings.review_rules = "Be brutal.".into();
        settings.review_auto_post = true;
        let auto = prompt(&Subject::Link("https://x.slack.com/archives/C/p1"), &settings);
        assert!(auto.contains("Be brutal.") && auto.contains("--approve") && auto.contains("one block per pull request"));
        assert!(standing_prompt(&settings).contains("post it to GitHub"));
        let note = note_for("review this pr https://github.com/PostHog/posthog/pull/130046", &settings).unwrap();
        assert!(note.contains("Be brutal.") && note.contains(FENCE));
        assert!(note_for("review this https://posthog.slack.com/archives/C0/p1", &settings).is_some());
        assert!(note_for("what does this function do?", &settings).is_none());
        assert!(note_for("I reviewed the docs", &settings).is_none(), "no pull request in sight");
        assert!(note_for(&auto, &settings).is_none(), "a review chat's own prompt already says it all");
    }
}

#[cfg(test)]
mod live {
    /// Prints the prompt a review of one pull request is started with.
    #[test]
    #[ignore]
    fn print_a_prompt() {
        let settings = crate::store::Settings::default();
        let pr = super::Subject::Pr { repo: "posthog/posthog", number: 130046, title: "", url: "https://github.com/PostHog/posthog/pull/130046", context: "" };
        println!("{}", super::prompt(&pr, &settings));
    }
}
