//! Worktrees agents make for themselves.
//!
//! Agents make git worktrees of their own: subagents that run isolated get
//! one under the room's `.claude/worktrees/`, and agents sometimes add one
//! next to the room (`sofia-sql` beside `sofia`). Each installs and builds
//! from scratch, unlike Productor's workspaces, which are copy-on-write
//! clones, so they take a lot of disk, and nothing removes them. This finds
//! them, says which can go without losing anything, and removes them.
//!
//! Nothing is lost on removal: uncommitted changes are first kept as a
//! commit under `refs/productor/removed/`, and branches are left alone.

use crate::git::git;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Extra {
    pub path: String,
    /// The repository it belongs to.
    pub repo: String,
    /// The workspace it was made from, when that can be told: it is inside
    /// that workspace, or beside it and named after it.
    pub workspace_id: Option<String>,
    /// The branch checked out, or the commit when none is.
    pub branch: String,
    pub kb: u64,
    /// Tracked files changed and files git does not know of (ignored ones
    /// such as dependencies do not count).
    pub changed: usize,
    pub untracked: usize,
    /// Commits not on any remote branch. None when that could not be told.
    pub unpushed: Option<usize>,
    /// One of the workspace's agents is at work, and may be using it.
    pub in_use: bool,
    /// When git last touched it, in milliseconds.
    pub touched: u64,
}

impl Extra {
    /// Removing it loses nothing and disturbs no one.
    pub fn safe(&self) -> bool {
        self.changed == 0 && self.untracked == 0 && self.unpushed == Some(0) && !self.in_use
    }
}

/// `git worktree list --porcelain`: each worktree's path.
fn parse_list(text: &str) -> Vec<PathBuf> {
    text.lines().filter_map(|line| line.strip_prefix("worktree ")).map(PathBuf::from).collect()
}

/// The workspace a worktree was made from: the one it is inside, or the
/// one beside it whose name it starts with. The closest match wins.
pub fn owner<'a>(path: &Path, workspaces: &'a [(String, PathBuf)]) -> Option<&'a str> {
    workspaces
        .iter()
        .filter(|(_, room)| {
            let inside = path.starts_with(room) && path != room.as_path();
            let beside = path.parent() == room.parent()
                && match (path.file_name(), room.file_name()) {
                    (Some(name), Some(room_name)) => {
                        name.to_string_lossy().starts_with(&format!("{}-", room_name.to_string_lossy()))
                    }
                    _ => false,
                };
            inside || beside
        })
        .max_by_key(|(_, room)| room.as_os_str().len())
        .map(|(id, _)| id.as_str())
}

/// The worktrees under `within` that are not one of `workspaces` nor the
/// shared checkouts, for each repository.
pub async fn find(
    repos: &[PathBuf],
    workspaces: &[(String, PathBuf)],
    within: &Path,
    busy: &(dyn Fn(&str) -> bool + Sync),
) -> Vec<Extra> {
    // Git reports paths with symbolic links resolved.
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let within = real(within);
    let workspaces: Vec<(String, PathBuf)> = workspaces.iter().map(|(id, room)| (id.clone(), real(room))).collect();
    let workspaces = workspaces.as_slice();
    let quick = within.join("quick");
    let mut found = Vec::new();
    for repo in repos {
        let Ok(listed) = git(repo, &["worktree", "list", "--porcelain"]).await else { continue };
        for path in parse_list(&listed) {
            let ours = workspaces.iter().any(|(_, room)| *room == path) || real(repo) == path;
            if !path.starts_with(&within) || ours || path.parent() == Some(quick.as_path()) || !path.exists() {
                continue;
            }
            let workspace_id = owner(&path, workspaces).map(str::to_string);
            let in_use = workspace_id.as_deref().is_some_and(busy);
            found.push(inspect(repo, &path, workspace_id, in_use).await);
        }
    }
    found.sort_by_key(|e| std::cmp::Reverse(e.kb));
    found
}

async fn inspect(repo: &Path, path: &Path, workspace_id: Option<String>, in_use: bool) -> Extra {
    let status = git(path, &["status", "--porcelain"]).await.unwrap_or_default();
    let untracked = status.lines().filter(|l| l.starts_with("??")).count();
    let changed = status.lines().filter(|l| !l.is_empty()).count() - untracked;
    let branch = match git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await {
        Ok(branch) => branch,
        Err(_) => git(path, &["rev-parse", "--short", "HEAD"]).await.unwrap_or_default(),
    };
    // Counted against every remote branch rather than the upstream, which
    // agents often never set: a pull request's head checked out bare is as
    // safe as a pushed branch.
    let unpushed = git(path, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).await.ok().and_then(|n| n.parse().ok());
    let kb = du(path).await;
    let touched = git(path, &["rev-parse", "--path-format=absolute", "--git-path", "index"])
        .await
        .ok()
        .and_then(|index| std::fs::metadata(index).ok()?.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Extra {
        path: path.to_string_lossy().to_string(),
        repo: repo.to_string_lossy().to_string(),
        workspace_id,
        branch,
        kb,
        changed,
        untracked,
        unpushed,
        in_use,
        touched,
    }
}

async fn du(path: &Path) -> u64 {
    let Ok(out) = tokio::process::Command::new("du").arg("-sk").arg(path).output().await else { return 0 };
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Where a removed worktree's uncommitted changes are kept.
pub fn kept_ref(path: &Path) -> String {
    let name: String = path
        .to_string_lossy()
        .rsplit('/')
        .next()
        .unwrap_or("worktree")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    format!("refs/productor/removed/{name}-{}", crate::now_ms())
}

/// Removes a worktree, and any made inside it first. Uncommitted changes
/// are kept under a ref, which is returned, rather than lost.
pub async fn remove(repo: &Path, path: &Path) -> Result<Vec<String>, String> {
    let path = &path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let listed = git(repo, &["worktree", "list", "--porcelain"]).await?;
    let mut targets: Vec<PathBuf> = parse_list(&listed).into_iter().filter(|p| p.starts_with(path)).collect();
    if targets.is_empty() {
        return Err(format!("{} is not a worktree of this repository.", path.display()));
    }
    // Deepest first, so each is removed before the one it is inside.
    targets.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    let mut kept = Vec::new();
    for target in targets {
        if target.exists() {
            let dirty = !git(&target, &["status", "--porcelain"]).await.unwrap_or_default().is_empty();
            if dirty {
                let name = kept_ref(&target);
                crate::git::snapshot(&target, &name).await?;
                kept.push(name);
            }
            let target = target.to_string_lossy();
            git(repo, &["worktree", "remove", "--force", &target]).await?;
        }
    }
    let _ = git(repo, &["worktree", "prune"]).await;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rooms() -> Vec<(String, PathBuf)> {
        vec![
            ("sofia".into(), PathBuf::from("/p/workspaces/posthog/sofia")),
            ("sofia-2".into(), PathBuf::from("/p/workspaces/posthog/sofia-2")),
            ("oslo".into(), PathBuf::from("/p/workspaces/posthog/oslo")),
        ]
    }

    #[test]
    fn tells_which_workspace_a_worktree_came_from() {
        let rooms = rooms();
        let of = |p: &str| owner(Path::new(p), &rooms);
        assert_eq!(of("/p/workspaces/posthog/sofia/.claude/worktrees/agent-1"), Some("sofia"), "inside");
        assert_eq!(of("/p/workspaces/posthog/sofia-sql"), Some("sofia"), "beside, named after it");
        assert_eq!(of("/p/workspaces/posthog/sofia-2-fix"), Some("sofia-2"), "the closest name wins");
        assert_eq!(of("/p/workspaces/posthog/sofia-2/.claude/worktrees/a"), Some("sofia-2"));
        assert_eq!(of("/p/workspaces/posthog/havana-x"), None, "from a workspace that is gone");
        assert_eq!(of("/p/workspaces/posthog/oslo"), None, "a workspace is not its own");
    }

    #[test]
    fn reads_worktree_paths() {
        let listed = "worktree /repo\nbare\n\nworktree /p/a\nHEAD 1234\nbranch refs/heads/x\n\nworktree /tmp/b\nHEAD 5678\ndetached\nprunable gitdir file points to non-existent location\n";
        assert_eq!(parse_list(listed), vec![PathBuf::from("/repo"), PathBuf::from("/p/a"), PathBuf::from("/tmp/b")]);
    }

    async fn repo_with_worktree() -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("productor-worktrees-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]).await.unwrap();
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        git(&repo, &["add", "."]).await.unwrap();
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "init"]).await.unwrap();
        let room = root.join("workspaces/room");
        git(&repo, &["worktree", "add", "-q", "-b", "room", &room.to_string_lossy(), "HEAD"]).await.unwrap();
        (root, repo, room)
    }

    #[tokio::test]
    async fn finds_agent_worktrees_and_removes_them_keeping_changes() {
        let (root, repo, room) = repo_with_worktree().await;
        // A subagent's, inside the room, with work in progress, and one inside that.
        let agent = room.join(".claude/worktrees/agent-1");
        git(&repo, &["worktree", "add", "-q", "-b", "agent", &agent.to_string_lossy(), "HEAD"]).await.unwrap();
        std::fs::write(agent.join("a.txt"), "changed").unwrap();
        let nested = agent.join(".claude/worktrees/agent-2");
        git(&repo, &["worktree", "add", "-q", "--detach", &nested.to_string_lossy(), "HEAD"]).await.unwrap();
        // One beside the room.
        let beside = root.join("workspaces/room-fix");
        git(&repo, &["worktree", "add", "-q", "-b", "fix", &beside.to_string_lossy(), "HEAD"]).await.unwrap();

        let rooms = vec![("room".to_string(), room.clone())];
        let found = find(&[repo.clone()], &rooms, &root, &|id: &str| id == "room").await;
        let by = |p: &Path| found.iter().find(|e| Path::new(&e.path) == p.canonicalize().unwrap()).unwrap_or_else(|| panic!("{} missing", p.display()));
        assert_eq!(found.len(), 3, "the room itself is not listed: {found:?}");
        assert_eq!(by(&agent).changed, 1);
        assert_eq!(by(&beside).workspace_id.as_deref(), Some("room"));
        assert!(by(&beside).in_use, "its workspace's agent is at work");
        // No remote, so nothing counts as pushed.
        assert_eq!(by(&beside).unpushed, Some(1));
        assert!(!by(&beside).safe());

        let kept = remove(&repo, &agent).await.unwrap();
        assert!(!agent.exists() && !nested.exists(), "removed with the one inside it");
        assert_eq!(kept.len(), 1, "only the changed one needed keeping");
        let saved = git(&repo, &["show", &format!("{}:a.txt", kept[0])]).await.unwrap();
        assert_eq!(saved, "changed");
        assert!(git(&repo, &["rev-parse", "--verify", "agent"]).await.is_ok(), "branches stay");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
