//! A brief on a pull request: what it changes and what could go wrong,
//! written so that reading it stands in for reading the code. An agent reads
//! the diff and the code around it, then explains the change in terms of
//! behaviour, walks through it in the order that makes it make sense, and
//! says where the risks are and how to check them. The brief is written in
//! a chat, so the user can ask about it and then have the same agent review
//! the pull request with all it has learned.

/// Marks the block a brief is written in, which the app lays out as a page.
pub const FENCE: &str = "```productor-brief";

/// The instructions for a brief on one pull request. `context` is what the
/// app knows of why the user was asked, such as which files they own and
/// what has been said on it already; it may be empty.
pub fn prompt(repo: &str, number: i64, title: &str, url: &str, context: &str) -> String {
    let context = if context.is_empty() { String::new() } else { format!("\n\n{context}") };
    format!(
        "Brief me on pull request #{number} in {repo}: {title}\n{url}{context}\n\n\
         I want to understand this change well enough to review it without reading the diff. Read all of it, and \
         the code around it, so that your brief can stand in for my reading the code. Do not review it yet: no \
         verdict, nothing posted to GitHub.\n\n\
         How to work: you are in a read-only checkout of the repository on its default branch. Read the pull request \
         with `gh pr view <number> --repo <repo>` and `gh pr diff <number> --repo <repo>`. To see a file as the pull \
         request has it, run `git fetch origin pull/<number>/head` and then `git show FETCH_HEAD:<path>`. Follow the \
         changed code out to what calls it and what it calls, so you can say what the change affects beyond its own \
         lines. Check what tests cover and what they miss.\n\n\
         Write for someone who knows the product but has not seen this code:\n\
         - Describe behaviour, not code. Say what a user, a request or a job does differently, with a concrete \
         example (\"an insight with a breakdown on a cohort now…\").\n\
         - Never name a function, class, flag or file without saying what it is for.\n\
         - Order the tour so each stop makes sense given the ones before: usually the core change first, then what \
         it ripples into, with mechanical changes (renames, moved code, generated files, snapshots) grouped at the \
         end.\n\
         - A risk is something that could plausibly go wrong in production or for users, with where it is and how \
         to check it. Rank them by how bad and how likely. Do not invent risks to fill the list, and say so if there \
         are none worth raising.\n\
         - Short sentences, plain words. Markdown is allowed inside text fields.\n\n\
         {format}",
        format = block_format(),
    )
}

/// What a review started in a chat that has already written the brief says
/// before the review instructions, so the agent builds on what it read.
pub const REVIEW_AFTER_BRIEF: &str = "Now review this pull request. You have already read it for the brief above: \
build on that rather than starting over, and check anything you were unsure of.";

fn block_format() -> String {
    format!(
        "End with one line of prose, then the brief as one block in exactly this form, with nothing after it. Do \
         not also write the brief out as prose.\n\n\
         {FENCE}\n\
         {{\n\
         \x20 \"repo\": \"owner/name\",\n\
         \x20 \"number\": 123,\n\
         \x20 \"title\": \"The pull request's title\",\n\
         \x20 \"gist\": \"What this pull request does, in one sentence a busy reviewer can act on.\",\n\
         \x20 \"background\": \"What this part of the product or codebase does and how it worked before, so the change makes sense. 2-4 sentences.\",\n\
         \x20 \"behaviour\": [{{\"who\": \"Who or what notices: users of X, the ingestion worker, the API\", \"before\": \"What happened before\", \"after\": \"What happens now\"}}],\n\
         \x20 \"tour\": [{{\n\
         \x20   \"title\": \"A short name for this part of the change\",\n\
         \x20   \"explanation\": \"What changed here and why, as behaviour, in 2-5 sentences. Say how it connects to the stops before it.\",\n\
         \x20   \"files\": [\"file/path\"],\n\
         \x20   \"kind\": \"core | supporting | mechanical\",\n\
         \x20   \"look_closely\": \"If this stop deserves a careful look, why, in one sentence. Otherwise empty.\"\n\
         \x20 }}],\n\
         \x20 \"risks\": [{{\n\
         \x20   \"level\": \"high | medium | low\",\n\
         \x20   \"title\": \"What could go wrong, in one plain sentence\",\n\
         \x20   \"explanation\": \"When it happens, who notices and how bad it is, with a concrete example.\",\n\
         \x20   \"path\": \"file/path\",\n\
         \x20   \"line\": 123,\n\
         \x20   \"check\": \"How to find out whether it is real: what to look at, try or ask the author.\"\n\
         \x20 }}],\n\
         \x20 \"blast_radius\": \"What else depends on the changed code and could be affected, beyond what the diff shows. 1-3 sentences.\",\n\
         \x20 \"tests\": {{\"covered\": \"What the tests check, in a sentence or two.\", \"missing\": \"What they do not, that matters. Empty if nothing.\"}},\n\
         \x20 \"focus\": \"If I only have five minutes for this, where to spend them, in 1-2 sentences.\",\n\
         \x20 \"size\": {{\"files\": 12, \"meaningful\": 4}}\n\
         }}\n\
         ```\n\n\
         `line` is the line in the pull request's version of the file, or null. `size.meaningful` is how many of \
         the changed files hold real changes rather than mechanical ones. The block must be valid JSON. If I ask \
         follow-up questions, answer in ordinary prose."
    )
}

/// Whether an agent's message holds a brief.
pub fn has_brief(reply: &str) -> bool {
    reply.contains(FENCE)
}

/// The brief's one-sentence gist, for the inbox, if the message holds one.
pub fn gist(reply: &str) -> Option<String> {
    let at = reply.find(FENCE)?;
    let body = &reply[at + FENCE.len()..];
    let brief: serde_json::Value = serde_json::Deserializer::from_str(body).into_iter().next()?.ok()?;
    brief["gist"].as_str().map(str::trim).filter(|g| !g.is_empty()).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_asks_for_a_brief_not_a_review() {
        let asked = prompt("o/r", 7, "Fix", "https://github.com/o/r/pull/7", "Only these 2 files are yours.");
        assert!(asked.contains("pull/7\n\nOnly these 2 files are yours."), "context follows the link");
        assert!(asked.contains(FENCE) && asked.contains("\"risks\"") && asked.contains("Do not review it yet"));
        assert!(!prompt("o/r", 7, "Fix", "u", "").contains("u\n\n\n"), "no empty context paragraph");
    }

    #[test]
    fn the_gist_is_read_from_the_block() {
        let reply = "Here it is.\n\n```productor-brief\n{\"gist\": \" Caches cohort lookups. \", \"tour\": []}\n```";
        assert!(has_brief(reply));
        assert_eq!(gist(reply).as_deref(), Some("Caches cohort lookups."));
        assert_eq!(gist("```productor-brief\n{\"gist\": \"\"}\n```"), None);
        assert_eq!(gist("no brief here"), None);
    }
}

#[cfg(test)]
mod live {
    /// Prints the prompt a brief on one pull request is started with, for
    /// trying it by hand: PRODUCTOR_BRIEF_PR=owner/name#123.
    #[test]
    #[ignore]
    fn print_a_prompt() {
        let pr = std::env::var("PRODUCTOR_BRIEF_PR").unwrap_or("posthog/posthog#145947".into());
        let (repo, number) = pr.split_once('#').unwrap();
        let url = format!("https://github.com/{repo}/pull/{number}");
        println!("{}", super::prompt(repo, number.parse().unwrap(), "", &url, ""));
    }
}
