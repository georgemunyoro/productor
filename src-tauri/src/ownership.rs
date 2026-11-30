//! Which parts of a pull request are the user's to review.
//!
//! Most review requests come from a CODEOWNERS file asking a team the user
//! is on, often for a few files in a much larger change that someone else
//! is already reviewing. Telling the agent which files those are lets it
//! review the user's part, rather than the whole change, when that is all
//! they were asked for.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::triage::{gh_json, gh_output};

/// Where GitHub looks for code owners, in its order. `CODEOWNERS-soft` is
/// not GitHub's, but some repositories (PostHog's among them) use it in the
/// same format to request reviews without requiring them.
const FILES: &[&str] = &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS", ".github/CODEOWNERS-soft"];
const KEEP: Duration = Duration::from_secs(15 * 60);

/// What the user owns of one pull request's changes.
#[derive(Debug, Default, PartialEq)]
pub struct Ownership {
    /// Changed files owned by the user or one of their teams, with the owner
    /// that makes them theirs.
    pub mine: Vec<(String, String)>,
    /// How many files the pull request changes.
    pub total: usize,
    /// People other than the user and the author whose latest review approves.
    pub approved_by: Vec<String>,
}

impl Ownership {
    /// Whether only some of the change is the user's.
    pub fn partial(&self) -> bool {
        !self.mine.is_empty() && self.mine.len() < self.total
    }

    fn owners(&self) -> String {
        let mut owners: Vec<&str> = self.mine.iter().map(|(_, o)| o.as_str()).collect();
        owners.sort();
        owners.dedup();
        owners.join(", ")
    }

    /// The facts in a line or two, for triage.
    pub fn facts(&self) -> String {
        let share = match self.mine.len() {
            0 => "none of the changed files are in areas the user or their teams own (CODEOWNERS)".to_string(),
            n if n == self.total => format!("all {n} changed files are in areas the user's side owns ({})", self.owners()),
            n => format!(
                "only {n} of the {} changed files {} in areas the user's side owns ({}): {}",
                self.total,
                if n == 1 { "is" } else { "are" },
                self.owners(),
                self.mine.iter().take(12).map(|(p, _)| p.as_str()).collect::<Vec<_>>().join(", ")
            ),
        };
        let approved = if self.approved_by.is_empty() {
            String::new()
        } else {
            format!("; already approved by {}", self.approved_by.join(", "))
        };
        format!("Code ownership: {share}{approved}.")
    }

    /// What a review agent is told, including how much to review.
    pub fn review_note(&self) -> String {
        if self.mine.is_empty() {
            return String::new();
        }
        let approved = if self.approved_by.is_empty() {
            "Nobody else has approved it yet.".to_string()
        } else {
            format!("{} already approved it.", self.approved_by.join(", "))
        };
        if !self.partial() {
            return format!(
                "Context: every file this changes is in an area I own or my team owns ({}). {approved}",
                self.owners()
            );
        }
        let files: Vec<&str> = self.mine.iter().take(60).map(|(p, _)| p.as_str()).collect();
        let more = self.mine.len().saturating_sub(files.len());
        let scope = if self.approved_by.is_empty() {
            "Review all of it, but give those files the closest look: they are why I was asked."
        } else {
            "Since someone else has approved, review only those files: read the rest only as far as you need to \
             judge them, and raise nothing about it. Start `change` with which part you reviewed, and in \
             `post.body` tell the author in one short sentence that I reviewed that part only."
        };
        format!(
            "Context: I was most likely asked because of code ownership. Of the {total} files this changes, only \
             {these} in an area I own or my team owns ({owners}):\n{list}{more}\n{approved} {scope} If my review \
             rules say otherwise, they win.",
            total = self.total,
            these = match self.mine.len() {
                1 => "this one is".to_string(),
                n => format!("these {n} are"),
            },
            owners = self.owners(),
            list = files.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n"),
            more = if more > 0 { format!("\n- and {more} more") } else { String::new() },
        )
    }
}

/// Works out what the user owns of a pull request. `files` are the changed
/// paths and `reviews` its `latestReviews`, as `gh pr view` gives them.
/// None when there is nothing to go on.
pub async fn compute(repo: &str, base: &str, author: &str, files: &[String], reviews: &Value) -> Option<Ownership> {
    if files.is_empty() {
        return None;
    }
    let rules = owner_rules(repo, base).await;
    if rules.is_empty() {
        return None;
    }
    let me = identity().await;
    if me.is_empty() {
        return None;
    }
    Some(assess(&rules, &me, author, files, reviews))
}

/// Fetches what it needs and works out what the user owns of a pull request.
pub async fn for_pr(repo: &str, number: i64) -> Option<Ownership> {
    let pr = gh_json(&["pr", "view", &number.to_string(), "--repo", repo, "--json", "files,baseRefName,latestReviews,author"]).await.ok()?;
    let files: Vec<String> = pr["files"].as_array()?.iter().filter_map(|f| f["path"].as_str().map(String::from)).collect();
    compute(repo, pr["baseRefName"].as_str()?, pr["author"]["login"].as_str().unwrap_or(""), &files, &pr["latestReviews"]).await
}

/// `me` is the user's handles, lowercased: `@login` first, then `@org/team`.
fn assess(rules: &[Vec<(String, Vec<String>)>], me: &[String], author: &str, files: &[String], reviews: &Value) -> Ownership {
    let login = me.first().map(|m| m.trim_start_matches('@')).unwrap_or("");
    let mine = files
        .iter()
        .filter_map(|path| {
            // Each file of rules counts on its own: the last match in it wins.
            rules.iter().find_map(|file| {
                let owners = &file.iter().rev().find(|(pattern, _)| matches(pattern, path))?.1;
                owners.iter().find(|o| me.contains(&o.to_lowercase())).map(|o| (path.clone(), o.clone()))
            })
        })
        .collect();
    let approved_by = reviews
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["state"] == "APPROVED")
        .filter_map(|r| r["author"]["login"].as_str())
        .filter(|who| !who.eq_ignore_ascii_case(login) && !who.eq_ignore_ascii_case(author))
        .map(String::from)
        .collect();
    Ownership { mine, total: files.len(), approved_by }
}

/// The rules of each CODEOWNERS file a repository has on a branch, as
/// (pattern, owners) in file order.
async fn owner_rules(repo: &str, base: &str) -> Vec<Vec<(String, Vec<String>)>> {
    static CACHE: Mutex<Option<HashMap<String, (Instant, Vec<Vec<(String, Vec<String>)>>)>>> = Mutex::new(None);
    let key = format!("{repo}@{base}");
    if let Some((at, rules)) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        if at.elapsed() < KEEP {
            return rules.clone();
        }
    }
    let mut all = Vec::new();
    for (i, path) in FILES.iter().enumerate() {
        // GitHub uses the first of its own three it finds; the soft file is extra.
        if i > 0 && i < 3 && !all.is_empty() {
            continue;
        }
        let url = format!("repos/{repo}/contents/{path}?ref={base}");
        if let Ok(raw) = gh_output(&["api", &url, "-H", "Accept: application/vnd.github.raw"]).await {
            let rules = parse(&String::from_utf8_lossy(&raw));
            if !rules.is_empty() {
                all.push(rules);
            }
        }
    }
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (Instant::now(), all.clone()));
    all
}

/// The user's handles as CODEOWNERS writes them, lowercased.
async fn identity() -> Vec<String> {
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    if let Some((at, me)) = CACHE.lock().unwrap().as_ref() {
        if at.elapsed() < KEEP {
            return me.clone();
        }
    }
    let Some(login) = gh_json(&["api", "user"]).await.ok().and_then(|u| u["login"].as_str().map(str::to_lowercase)) else {
        return Vec::new();
    };
    let mut me = vec![format!("@{login}")];
    if let Ok(teams) = gh_json(&["api", "user/teams?per_page=100"]).await {
        for team in teams.as_array().into_iter().flatten() {
            if let (Some(org), Some(slug)) = (team["organization"]["login"].as_str(), team["slug"].as_str()) {
                me.push(format!("@{org}/{slug}").to_lowercase());
            }
        }
    }
    *CACHE.lock().unwrap() = Some((Instant::now(), me.clone()));
    me
}

fn parse(text: &str) -> Vec<(String, Vec<String>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut parts = line.split_whitespace();
            let pattern = parts.next()?.to_string();
            Some((pattern, parts.map(String::from).collect()))
        })
        .collect()
}

/// Whether a CODEOWNERS pattern covers a file, by GitHub's gitignore-like
/// rules: a pattern with a slash before its end is anchored at the root,
/// one without matches at any depth, and a match on a directory covers
/// everything in it.
fn matches(pattern: &str, path: &str) -> bool {
    let dir_only = pattern.ends_with('/');
    let trimmed = pattern.trim_end_matches('/');
    let anchored = trimmed.starts_with('/') || trimmed.contains('/');
    let trimmed = trimmed.trim_start_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let mut want: Vec<&str> = trimmed.split('/').collect();
    if !anchored {
        want.insert(0, "**");
    }
    let have: Vec<&str> = path.split('/').collect();
    // `docs/*` is the files directly in docs, not those further down.
    let covers_below = want.last() != Some(&"*");
    (0..=have.len()).any(|end| {
        let whole = end == have.len();
        if whole && dir_only {
            return false;
        }
        if !whole && !covers_below {
            return false;
        }
        end > 0 && segments(&want, &have[..end])
    })
}

fn segments(want: &[&str], have: &[&str]) -> bool {
    match want.split_first() {
        None => have.is_empty(),
        Some((&"**", rest)) => (0..=have.len()).any(|skip| segments(rest, &have[skip..])),
        Some((first, rest)) => have.split_first().is_some_and(|(h, more)| glob(first.as_bytes(), h.as_bytes()) && segments(rest, more)),
    }
}

/// `*` and `?` within one path segment.
fn glob(p: &[u8], s: &[u8]) -> bool {
    match (p.split_first(), s.split_first()) {
        (None, _) => s.is_empty(),
        (Some((b'*', rest)), _) => (0..=s.len()).any(|skip| glob(rest, &s[skip..])),
        (Some((b'?', rest)), Some((_, more))) => glob(rest, more),
        (Some((c, rest)), Some((d, more))) => c == d && glob(rest, more),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn patterns_match_as_github_says() {
        let yes = |p: &str, f: &str| assert!(matches(p, f), "{p} should match {f}");
        let no = |p: &str, f: &str| assert!(!matches(p, f), "{p} should not match {f}");
        yes("posthog/hogql/**", "posthog/hogql/parser.py");
        yes("posthog/hogql/**", "posthog/hogql/database/schema/events.py");
        no("posthog/hogql/**", "posthog/hogql_queries/runner.py");
        no("posthog/hogql/**", "ee/posthog/hogql/x.py");
        yes("posthog/hogql/", "posthog/hogql/a/b.py");
        yes("/posthog/auth.py", "posthog/auth.py");
        no("/posthog/auth.py", "ee/posthog/auth.py");
        yes("*.js", "frontend/src/a.js");
        no("*.js", "frontend/src/a.ts");
        yes("*", "anything/at/all.txt");
        yes("apps/", "src/apps/x.ts");
        no("apps/", "src/apps");
        yes("docs/*", "docs/intro.md");
        no("docs/*", "docs/build/intro.md");
        yes("**/logs", "a/b/logs/today.txt");
        yes("CODEOWNERS", ".github/CODEOWNERS");
        yes("frontend/src/scenes/funnels/", "frontend/src/scenes/funnels/Funnel.tsx");
        yes("frontend/src/queries/latest-versions.ts", "frontend/src/queries/latest-versions.ts");
        no("frontend/src/queries/latest-versions.ts", "frontend/src/queries/latest-versions.tsx");
    }

    #[test]
    fn finds_the_users_part_of_a_change() {
        let hard = parse("# comment\n* @PostHog/everyone-but-not-me\nposthog/hogql/** @PostHog/hogql # HogQL\nposthog/hogql/legacy/** @PostHog/other\n");
        let soft = parse("frontend/src/queries/ @someone @George\n");
        let me = vec!["@george".to_string(), "@posthog/hogql".to_string()];
        let files: Vec<String> = ["posthog/hogql/parser.py", "posthog/hogql/legacy/old.py", "frontend/src/queries/q.ts", "posthog/api/x.py"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let reviews = json!([
            { "author": { "login": "bo" }, "state": "APPROVED" },
            { "author": { "login": "cy" }, "state": "CHANGES_REQUESTED" },
            { "author": { "login": "George" }, "state": "APPROVED" },
        ]);
        let own = assess(&[hard, soft], &me, "ann", &files, &reviews);
        assert_eq!(
            own.mine,
            vec![("posthog/hogql/parser.py".to_string(), "@PostHog/hogql".to_string()), ("frontend/src/queries/q.ts".into(), "@George".into())],
            "the last matching rule wins, so legacy/ is someone else's"
        );
        assert_eq!((own.total, own.approved_by.clone()), (4, vec!["bo".to_string()]));
        assert!(own.partial());

        let note = own.review_note();
        assert!(note.contains("only these 2") && note.contains("- posthog/hogql/parser.py") && note.contains("review only those files"), "{note}");
        assert!(own.facts().contains("only 2 of the 4") && own.facts().contains("already approved by bo"));

        let nobody = Ownership { approved_by: vec![], ..own };
        assert!(nobody.review_note().contains("closest look"));
        let none = Ownership { total: 3, ..Ownership::default() };
        assert_eq!(none.review_note(), "");
        assert!(none.facts().contains("none of the changed files"));
    }

    /// The real thing, read-only. Needs `gh` logged in.
    /// `PRODUCTOR_OWNERSHIP_PR=owner/name#123`.
    #[tokio::test]
    #[ignore]
    async fn reads_real_ownership() {
        let target = std::env::var("PRODUCTOR_OWNERSHIP_PR").unwrap_or("PostHog/posthog#1".into());
        let (repo, number) = target.split_once('#').unwrap();
        let own = for_pr(repo, number.parse().unwrap()).await;
        println!("{own:#?}");
        if let Some(own) = own {
            println!("{}\n\n{}", own.facts(), own.review_note());
        }
    }
}
