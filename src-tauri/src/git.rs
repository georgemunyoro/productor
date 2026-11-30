use std::path::Path;
use tokio::process::Command;

/// Runs git and returns stdout exactly as written.
pub async fn git_raw(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .envs(envs.iter().copied())
        .output()
        .await
        .map_err(|e| format!("failed to run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub async fn git_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String, String> {
    git_raw(dir, args, envs).await.map(|out| out.trim().to_string())
}

/// Runs git, giving up and killing it if it takes longer than `limit`. For
/// network operations, which can stall or simply be very slow on a
/// repository with many thousands of remote branches.
pub async fn git_within(dir: &Path, args: &[&str], limit: std::time::Duration) -> Result<String, String> {
    let mut command = Command::new("git");
    command.current_dir(dir).args(args).kill_on_drop(true);
    match tokio::time::timeout(limit, command.output()).await {
        Err(_) => Err(format!("git {} took longer than {}s", args.join(" "), limit.as_secs())),
        Ok(Err(e)) => Err(format!("failed to run git: {e}")),
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        Ok(Ok(out)) => Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())),
    }
}

pub async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_env(dir, args, &[]).await
}

/// The ref new workspaces branch from: origin's default branch when there is
/// a remote, otherwise whatever is checked out.
pub async fn default_base(repo: &Path) -> Result<String, String> {
    if let Ok(head) = git(repo, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).await {
        return Ok(head);
    }
    for candidate in ["origin/main", "origin/master"] {
        if git(repo, &["rev-parse", "--verify", "--quiet", candidate]).await.is_ok() {
            return Ok(candidate.to_string());
        }
    }
    let current = git(repo, &["branch", "--show-current"]).await?;
    if current.is_empty() {
        git(repo, &["rev-parse", "HEAD"]).await
    } else {
        Ok(current)
    }
}

/// Whether two paths are on the same volume, which copy-on-write cloning needs.
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

/// Fills `dest` with copy-on-write clones of everything in `seed` except its
/// git link. On APFS a clone shares the original's disk blocks until one of
/// them is changed, so this costs almost no space however large the seed.
async fn clone_contents(seed: &Path, dest: &Path) -> Result<(), String> {
    let entries: Vec<std::path::PathBuf> = std::fs::read_dir(seed)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n != ".git"))
        .collect();
    // One `cp` per top-level entry, side by side: most of the time goes on
    // the few huge ones (dependency folders), which this keeps from queuing
    // behind each other.
    let mut copies = tokio::task::JoinSet::new();
    for entry in entries {
        let dest = dest.to_path_buf();
        copies.spawn(async move {
            // -c clones, -R recurses, -p keeps modes and times.
            Command::new("cp").arg("-cRp").arg(&entry).arg(&dest).output().await.map(|out| out.status.success())
        });
    }
    let mut ok = true;
    while let Some(done) = copies.join_next().await {
        ok &= matches!(done, Ok(Ok(true)));
    }
    if ok { Ok(()) } else { Err("could not clone the seed checkout".into()) }
}

/// Adds a worktree at `path`. `flags` and `start` are what `git worktree
/// add` would be given (for example `["--no-track", "-b", "name"]` and a
/// commit).
///
/// With a `seed` (another checkout of the same repository on the same
/// volume) the worktree starts as a copy-on-write clone of it, then has its
/// tracked files brought to `start`. Everything git ignores comes along for
/// free: installed dependencies, build caches, local env files. That is most
/// of what a checkout of a large project weighs, so a seeded worktree is
/// both far smaller on disk and ready to use without a fresh install.
/// Returns whether it was seeded.
pub async fn add_worktree(repo: &Path, path: &Path, flags: &[&str], start: &str, seed: Option<&Path>) -> Result<bool, String> {
    let path_str = path.to_string_lossy().to_string();
    let parent = path.parent().unwrap_or(path);
    let seed = seed.filter(|seed| seed.is_dir() && *seed != path && same_volume(seed, parent));
    let Some(seed) = seed else {
        let mut args = vec!["worktree", "add"];
        args.extend_from_slice(flags);
        args.extend_from_slice(&[&path_str, start]);
        git(repo, &args).await?;
        return Ok(false);
    };

    let mut args = vec!["worktree", "add", "--no-checkout"];
    args.extend_from_slice(flags);
    args.extend_from_slice(&[&path_str, start]);
    git(repo, &args).await?;
    if clone_contents(seed, path).await.is_err() {
        // Whatever did get copied is overwritten by an ordinary checkout.
        git(path, &["reset", "--hard", "--quiet"]).await?;
        let _ = git(path, &["clean", "-fdq"]).await;
        return Ok(false);
    }
    // The files are the seed's; the branch is ours. Point the index at our
    // commit without touching files, rewrite only the tracked files that
    // differ, and drop what the seed had that our commit does not. Ignored
    // files are left alone throughout.
    git(path, &["reset", "--quiet"]).await?;
    git(path, &["checkout", "--quiet", "--", "."]).await?;
    git(path, &["clean", "-fdq"]).await?;
    Ok(true)
}

/// Writes the full working tree (tracked, modified and untracked files, but
/// not ignored ones) as a tree object, without touching HEAD, the index or
/// the working tree. Uses a throwaway copy of the index so an agent running
/// in the worktree is not disturbed.
pub async fn worktree_tree(worktree: &Path) -> Result<String, String> {
    let index = git(worktree, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).await?;
    let tmp = std::env::temp_dir().join(format!("productor-index-{}", uuid::Uuid::new_v4()));
    if Path::new(&index).exists() {
        tokio::fs::copy(&index, &tmp).await.map_err(|e| e.to_string())?;
    }
    let tmp_str = tmp.to_string_lossy().to_string();
    let env = [("GIT_INDEX_FILE", tmp_str.as_str())];

    let result = async {
        git_env(worktree, &["add", "-A"], &env).await?;
        git_env(worktree, &["write-tree"], &env).await
    }
    .await;

    let _ = tokio::fs::remove_file(&tmp).await;
    result
}

/// Records the current working tree as a commit under `refname`.
pub async fn snapshot(worktree: &Path, refname: &str) -> Result<String, String> {
    let tree = worktree_tree(worktree).await?;
    let head = git(worktree, &["rev-parse", "HEAD"]).await?;
    let sha = git(
        worktree,
        &[
            "-c", "user.name=Productor",
            "-c", "user.email=productor@localhost",
            // Snapshots are internal bookkeeping; signing them would call on
            // the user's signing key after every turn.
            "-c", "commit.gpgsign=false",
            "commit-tree", &tree, "-p", &head, "-m", "productor snapshot",
        ],
    )
    .await?;
    git(worktree, &["update-ref", refname, &sha]).await?;
    Ok(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn snapshot_captures_untracked_files_without_touching_the_index() {
        let dir = std::env::temp_dir().join(format!("productor-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]).await.unwrap();
        std::fs::write(dir.join("tracked.txt"), "one").unwrap();
        git(&dir, &["add", "."]).await.unwrap();
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "init"]).await.unwrap();

        std::fs::write(dir.join("tracked.txt"), "two").unwrap();
        std::fs::write(dir.join("new.txt"), "new").unwrap();
        let status_before = git(&dir, &["status", "--porcelain"]).await.unwrap();

        let sha = snapshot(&dir, "refs/productor/snapshots/test/1").await.unwrap();

        assert_eq!(git(&dir, &["show", &format!("{sha}:tracked.txt")]).await.unwrap(), "two");
        assert_eq!(git(&dir, &["show", &format!("{sha}:new.txt")]).await.unwrap(), "new");
        assert_eq!(git(&dir, &["rev-parse", "refs/productor/snapshots/test/1"]).await.unwrap(), sha);
        assert_eq!(git(&dir, &["status", "--porcelain"]).await.unwrap(), status_before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The sequence archiving and restoring a workspace relies on: snapshot,
    /// remove the worktree, add it back on its branch, lay the snapshot over it.
    #[tokio::test]
    async fn an_archived_worktree_comes_back_with_its_uncommitted_work() {
        let root = std::env::temp_dir().join(format!("productor-test-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]).await.unwrap();
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        git(&repo, &["add", "."]).await.unwrap();
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "init"]).await.unwrap();
        let tree = root.join("wt");
        let tree_str = tree.to_string_lossy().to_string();
        git(&repo, &["worktree", "add", "-q", "-b", "t/wt", &tree_str, "HEAD"]).await.unwrap();
        std::fs::write(tree.join("a.txt"), "edited").unwrap();
        std::fs::write(tree.join("new.txt"), "untracked").unwrap();

        snapshot(&tree, "refs/productor/archive/w").await.unwrap();
        git(&repo, &["worktree", "remove", "--force", &tree_str]).await.unwrap();
        assert!(!tree.exists());

        git(&repo, &["worktree", "add", &tree_str, "t/wt"]).await.unwrap();
        assert_eq!(std::fs::read_to_string(tree.join("a.txt")).unwrap(), "one");
        git(&tree, &["read-tree", "--reset", "-u", "refs/productor/archive/w"]).await.unwrap();
        git(&tree, &["reset", "--quiet"]).await.unwrap();
        assert_eq!(std::fs::read_to_string(tree.join("a.txt")).unwrap(), "edited");
        assert_eq!(std::fs::read_to_string(tree.join("new.txt")).unwrap(), "untracked");
        let status = git(&tree, &["status", "--porcelain"]).await.unwrap();
        assert!(status.contains("M a.txt") && status.contains("?? new.txt"), "work is uncommitted again: {status}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn a_seeded_worktree_shares_ignored_files_and_matches_its_commit() {
        let root = std::env::temp_dir().join(format!("productor-test-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]).await.unwrap();
        std::fs::write(repo.join(".gitignore"), "deps/\n.env\n").unwrap();
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        std::fs::write(repo.join("gone-later.txt"), "x").unwrap();
        git(&repo, &["add", "."]).await.unwrap();
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm"];
        git(&repo, &[&commit[..], &["first"]].concat()).await.unwrap();
        let first = git(&repo, &["rev-parse", "HEAD"]).await.unwrap();
        std::fs::remove_file(repo.join("gone-later.txt")).unwrap();
        std::fs::write(repo.join("b.txt"), "new in second").unwrap();
        git(&repo, &["add", "-A"]).await.unwrap();
        git(&repo, &[&commit[..], &["second"]].concat()).await.unwrap();

        // The seed: a checkout of the first commit that has been lived in.
        let seed = root.join("seed");
        git(&repo, &["worktree", "add", "-q", "-b", "seed", &seed.to_string_lossy(), &first]).await.unwrap();
        std::fs::create_dir_all(seed.join("deps/pkg")).unwrap();
        std::fs::write(seed.join("deps/pkg/lib.bin"), vec![7u8; 4096]).unwrap();
        std::fs::write(seed.join(".env"), "SECRET=1").unwrap();
        std::fs::write(seed.join("a.txt"), "edited in the seed").unwrap();
        std::fs::write(seed.join("scratch.txt"), "untracked in the seed").unwrap();

        let fresh = root.join("fresh");
        let seeded = add_worktree(&repo, &fresh, &["--no-track", "-b", "fresh"], "HEAD", Some(&seed)).await.unwrap();
        assert!(seeded);
        // Ignored files come across...
        assert_eq!(std::fs::read(fresh.join("deps/pkg/lib.bin")).unwrap(), vec![7u8; 4096]);
        assert_eq!(std::fs::read_to_string(fresh.join(".env")).unwrap(), "SECRET=1");
        // ...and everything tracked is exactly the second commit.
        assert_eq!(std::fs::read_to_string(fresh.join("a.txt")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(fresh.join("b.txt")).unwrap(), "new in second");
        assert!(!fresh.join("gone-later.txt").exists(), "a file the commit dropped");
        assert!(!fresh.join("scratch.txt").exists(), "the seed's untracked file");
        assert_eq!(git(&fresh, &["status", "--porcelain"]).await.unwrap(), "");
        assert_eq!(git(&fresh, &["branch", "--show-current"]).await.unwrap(), "fresh");
        // The seed itself is untouched.
        assert_eq!(std::fs::read_to_string(seed.join("a.txt")).unwrap(), "edited in the seed");
        assert!(seed.join("scratch.txt").exists());

        // Without a seed it is an ordinary worktree.
        let plain = root.join("plain");
        assert!(!add_worktree(&repo, &plain, &["--no-track", "-b", "plain"], "HEAD", None).await.unwrap());
        assert!(!plain.join("deps").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
