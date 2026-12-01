//! What has already been said on a pull request: its review threads, the
//! reviews left on it and its conversation. A review agent is told all of
//! it, so it does not raise again what others already raised, can check
//! whether the user's own earlier comments were dealt with, and takes the
//! author's explanations into account.

use serde_json::Value;

use crate::triage::gh_json;

/// How much of the discussion the agent is given, so a long-running pull
/// request cannot crowd out the code.
const MAX_CHARS: usize = 24_000;
const COMMENT_CHARS: usize = 600;

#[derive(Debug, Default, PartialEq)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub bot: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Thread {
    pub path: String,
    pub line: Option<i64>,
    pub resolved: bool,
    pub outdated: bool,
    pub comments: Vec<Comment>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Review {
    pub author: String,
    /// APPROVED, CHANGES_REQUESTED, COMMENTED or DISMISSED.
    pub state: String,
    pub body: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Discussion {
    /// The user's login, so their own comments can be told apart.
    pub me: String,
    pub author: String,
    pub threads: Vec<Thread>,
    pub reviews: Vec<Review>,
    pub conversation: Vec<Comment>,
}

/// Fetches what has been said on a pull request. None if GitHub cannot be
/// asked or there is nothing.
pub async fn for_pr(repo: &str, number: i64) -> Option<Discussion> {
    let (owner, name) = repo.split_once('/')?;
    let query = "query($owner:String!,$name:String!,$number:Int!){viewer{login} repository(owner:$owner,name:$name){\
                 pullRequest(number:$number){author{login __typename} \
                 reviewThreads(first:100){nodes{isResolved isOutdated path line originalLine \
                 comments(first:30){nodes{author{login __typename} body}}}} \
                 reviews(last:40){nodes{author{login __typename} state body}} \
                 comments(last:30){nodes{author{login __typename} body}}}}}";
    let response = gh_json(&[
        "api", "graphql",
        "-f", &format!("query={query}"),
        "-F", &format!("owner={owner}"),
        "-F", &format!("name={name}"),
        "-F", &format!("number={number}"),
    ])
    .await
    .ok()?;
    let discussion = parse(&response);
    (!discussion.is_empty()).then_some(discussion)
}

fn parse(response: &Value) -> Discussion {
    let pr = &response["data"]["repository"]["pullRequest"];
    let login = |v: &Value| v["author"]["login"].as_str().unwrap_or("someone").to_string();
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let comments = |v: &Value| -> Vec<Comment> {
        nodes(v)
            .iter()
            .map(|c| Comment {
                author: login(c),
                body: without_html_comments(c["body"].as_str().unwrap_or("")).trim().to_string(),
                // GraphQL names bots without their "[bot]".
                bot: c["author"]["__typename"] == "Bot" || login(c).ends_with("[bot]"),
            })
            .filter(|c| !c.body.is_empty())
            .collect()
    };
    Discussion {
        me: response["data"]["viewer"]["login"].as_str().unwrap_or("").to_string(),
        author: pr["author"]["login"].as_str().unwrap_or("").to_string(),
        threads: nodes(&pr["reviewThreads"])
            .iter()
            .map(|t| Thread {
                path: t["path"].as_str().unwrap_or("").to_string(),
                line: t["line"].as_i64().or(t["originalLine"].as_i64()),
                resolved: t["isResolved"] == true,
                outdated: t["isOutdated"] == true,
                comments: comments(&t["comments"]),
            })
            .filter(|t| !t.comments.is_empty())
            .collect(),
        // A review with no summary and no verdict worth knowing is just
        // the wrapper of its line comments, which the threads already show.
        reviews: nodes(&pr["reviews"])
            .iter()
            .map(|r| Review {
                author: login(r),
                state: r["state"].as_str().unwrap_or("").to_string(),
                body: r["body"].as_str().unwrap_or("").trim().to_string(),
            })
            .filter(|r| !r.body.is_empty() || matches!(r.state.as_str(), "APPROVED" | "CHANGES_REQUESTED"))
            .collect(),
        // Bots fill the conversation with deploy previews and coverage
        // tables; people's comments are what matter here.
        conversation: comments(&pr["comments"]).into_iter().filter(|c| !c.bot).collect(),
    }
}

/// Text with `<!-- … -->` taken out: bots hide markers in their comments.
fn without_html_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

impl Discussion {
    fn is_empty(&self) -> bool {
        self.threads.is_empty() && self.reviews.is_empty() && self.conversation.is_empty()
    }

    fn who(&self, author: &str) -> String {
        if !self.me.is_empty() && author.eq_ignore_ascii_case(&self.me) {
            format!("{author} (me)")
        } else if !self.author.is_empty() && author.eq_ignore_ascii_case(&self.author) {
            format!("{author} (author)")
        } else {
            author.to_string()
        }
    }

    /// Whether the user has said anything on the pull request before.
    pub fn mine(&self) -> bool {
        let me = |a: &str| !self.me.is_empty() && a.eq_ignore_ascii_case(&self.me);
        self.threads.iter().any(|t| t.comments.iter().any(|c| me(&c.author)))
            || self.reviews.iter().any(|r| me(&r.author))
            || self.conversation.iter().any(|c| me(&c.author))
    }

    /// What a review agent is told about it.
    pub fn review_note(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let clip = |text: &str| -> String {
            let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            match one_line.char_indices().nth(COMMENT_CHARS) {
                Some((at, _)) => format!("{}…", &one_line[..at]),
                None => one_line,
            }
        };
        let mut out = String::from("Context: what has already been said on this pull request.\n");
        if !self.reviews.is_empty() {
            out.push_str("\nReviews:\n");
            for r in &self.reviews {
                let state = r.state.to_lowercase().replace('_', " ");
                let body = if r.body.is_empty() { String::new() } else { format!(": {}", clip(&r.body)) };
                out.push_str(&format!("- {} {state}{body}\n", self.who(&r.author)));
            }
        }
        // Open threads first: they are what still needs an answer.
        let mut threads: Vec<&Thread> = self.threads.iter().collect();
        threads.sort_by_key(|t| (t.resolved, t.outdated));
        if !threads.is_empty() {
            out.push_str("\nReview threads:\n");
            for t in threads {
                let mut state = vec![if t.resolved { "resolved" } else { "open" }];
                if t.outdated {
                    state.push("outdated: the code has changed since");
                }
                let place = match t.line {
                    Some(line) => format!("{}:{line}", t.path),
                    None => t.path.clone(),
                };
                out.push_str(&format!("- {place} ({})\n", state.join(", ")));
                for c in &t.comments {
                    out.push_str(&format!("    {}: {}\n", self.who(&c.author), clip(&c.body)));
                }
            }
        }
        if !self.conversation.is_empty() {
            out.push_str("\nConversation:\n");
            for c in &self.conversation {
                out.push_str(&format!("- {}: {}\n", self.who(&c.author), clip(&c.body)));
            }
        }
        if out.chars().count() > MAX_CHARS {
            out = out.chars().take(MAX_CHARS).collect();
            out.push_str("\n(cut short; read the rest with `gh pr view <number> --comments` if you need it)\n");
        }
        out.push_str(
            "\nUse it: do not raise anything someone has already raised. If an open point still applies and matters, \
             back it in `post.body`, naming whose point it was, rather than adding a line comment of your own. Treat a point \
             the author has answered as settled unless the answer is wrong, and say why if it is. Leave resolved \
             threads alone unless the code now breaks what was agreed.",
        );
        if self.mine() {
            out.push_str(
                " I have commented here before: check each of my earlier points against the latest code, and say \
                 in `change` which are fixed and which still stand. A point of mine that still stands is still a blocker.",
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn response() -> Value {
        json!({ "data": {
            "viewer": { "login": "george" },
            "repository": { "pullRequest": {
                "author": { "login": "ann" },
                "reviewThreads": { "nodes": [
                    { "isResolved": true, "isOutdated": true, "path": "a.py", "line": null, "originalLine": 3,
                      "comments": { "nodes": [{ "author": { "login": "bo" }, "body": "Typo" }] } },
                    { "isResolved": false, "isOutdated": false, "path": "b.py", "line": 12,
                      "comments": { "nodes": [
                          { "author": { "login": "George" }, "body": "This drops rows\nwhen the list is empty." },
                          { "author": { "login": "ann" }, "body": "It can't be empty here, the caller checks." },
                      ] } },
                    { "isResolved": false, "path": "c.py", "comments": { "nodes": [] } },
                ] },
                "reviews": { "nodes": [
                    { "author": { "login": "George" }, "state": "CHANGES_REQUESTED", "body": "" },
                    { "author": { "login": "bo" }, "state": "COMMENTED", "body": "" },
                    { "author": { "login": "cy" }, "state": "APPROVED", "body": "LGTM" },
                ] },
                "comments": { "nodes": [
                    { "author": { "login": "vercel[bot]" }, "body": "Preview ready" },
                    { "author": { "login": "github-actions", "__typename": "Bot" }, "body": "<!-- ci --> CI report" },
                    { "author": { "login": "ann" }, "body": "Rebased on master." },
                ] },
            } },
        } })
    }

    #[test]
    fn reads_what_has_been_said() {
        let d = parse(&response());
        assert_eq!((d.me.as_str(), d.author.as_str()), ("george", "ann"));
        assert_eq!(d.threads.len(), 2, "a thread with no comments is dropped");
        assert_eq!(d.threads[0].line, Some(3), "an outdated thread keeps its original line");
        assert_eq!(d.reviews.len(), 2, "an empty COMMENTED review only wraps its line comments");
        assert_eq!(d.conversation, vec![Comment { author: "ann".into(), body: "Rebased on master.".into(), bot: false }], "bots are left out");
        assert_eq!(without_html_comments("a <!-- hidden --> b <!-- open"), "a  b ");
        assert!(d.mine());
    }

    #[test]
    fn tells_the_agent_what_to_do_with_it() {
        let note = parse(&response()).review_note();
        let open = note.find("b.py:12 (open)").expect("the open thread is listed");
        let resolved = note.find("a.py:3 (resolved, outdated").expect("the resolved one too");
        assert!(open < resolved, "open threads come first:\n{note}");
        for wanted in [
            "George (me): This drops rows when the list is empty.",
            "ann (author): It can't be empty here",
            "George (me) changes requested",
            "cy approved: LGTM",
            "do not raise anything someone has already raised",
            "check each of my earlier points",
        ] {
            assert!(note.contains(wanted), "missing {wanted:?} in:\n{note}");
        }

        let mut quiet = parse(&response());
        quiet.me = "someone-else".into();
        assert!(!quiet.review_note().contains("check each of my earlier points"));
        assert_eq!(Discussion::default().review_note(), "");
    }

    #[test]
    fn long_discussions_are_cut_short() {
        let mut d = parse(&response());
        d.conversation = (0..200).map(|i| Comment { author: "dee".into(), body: format!("{i} {}", "word ".repeat(200)), bot: false }).collect();
        let note = d.review_note();
        assert!(note.chars().count() < MAX_CHARS + 1500 && note.contains("cut short"));
        assert!(note.ends_with("still a blocker."), "the instructions survive the cut");
    }

    /// The real thing, read-only. `PRODUCTOR_DISCUSSION_PR=owner/name#123`.
    #[tokio::test]
    #[ignore]
    async fn reads_a_real_discussion() {
        let target = std::env::var("PRODUCTOR_DISCUSSION_PR").unwrap_or("PostHog/posthog#1".into());
        let (repo, number) = target.split_once('#').unwrap();
        let d = for_pr(repo, number.parse().unwrap()).await;
        println!("{}", d.map(|d| d.review_note()).unwrap_or("(nothing)".into()));
    }
}
