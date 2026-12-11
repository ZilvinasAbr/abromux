//! Single-repo git worktrees (⇧⌘N): detached worktrees checked out from the
//! latest `origin/<default>` into `~/.abromux/worktrees/<repo>/<slug>/`.
//!
//! Files and git only, so tests run without UI or OS calls.

use crate::links::is_jira_key;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub path: PathBuf,
    pub repo_path: PathBuf,
    pub repo_name: String,
    pub base_ref: String,
    pub fetch_warning: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeStatus {
    pub dirty_files: usize,
    pub unpushed_commits: usize,
    pub detached_commits_ahead: usize,
    pub branch: Option<String>,
}

impl WorktreeStatus {
    pub fn has_unsaved_work(&self) -> bool {
        self.dirty_files > 0 || self.unpushed_commits > 0 || self.detached_commits_ahead > 0
    }
}

/// Where worktrees go: `$ABROMUX_WORKTREES_DIR`, else `configured`
/// (`app.worktreesDirectory`), else `default`.
pub fn root(configured: Option<&str>, default: PathBuf) -> PathBuf {
    let env = std::env::var("ABROMUX_WORKTREES_DIR").ok();
    [env.as_deref(), configured]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(crate::paths::expand_tilde)
        .unwrap_or(default)
}

fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .output()
        .map_err(|e| format!("running git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("git {} failed ({})", args.join(" "), out.status)
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Resolve the main repository root for `dir`, even when `dir` is inside a
/// linked worktree.
pub fn main_repo_root(dir: &Path) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    if let Ok(common) = git_stdout(dir, &["rev-parse", "--git-common-dir"])
        && !common.is_empty()
    {
        let common_path = {
            let p = Path::new(&common);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            }
        };
        let canon = std::fs::canonicalize(&common_path).unwrap_or(common_path);
        if canon.file_name().and_then(|n| n.to_str()) == Some(".git")
            && let Some(parent) = canon.parent()
        {
            return Some(parent.to_path_buf());
        }
    }
    let top = git_stdout(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    if top.is_empty() {
        return None;
    }
    let p = PathBuf::from(top);
    Some(std::fs::canonicalize(&p).unwrap_or(p))
}

/// Determine the remote default branch (`(Some("main"), "origin/main")`)
/// with fallback to `origin/main`, `origin/master`, or local `HEAD`.
pub fn default_remote_branch(repo: &Path) -> (Option<String>, String) {
    if let Ok(head) = git_stdout(repo, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"])
        && let Some(branch) = head.strip_prefix("origin/")
        && !branch.is_empty()
    {
        return (Some(branch.to_string()), format!("origin/{branch}"));
    }
    for candidate in ["main", "master"] {
        let r = format!("refs/remotes/origin/{candidate}");
        if git_stdout(repo, &["rev-parse", "--verify", "--quiet", &r]).is_ok() {
            return (Some(candidate.to_string()), format!("origin/{candidate}"));
        }
    }
    (None, "HEAD".to_string())
}

/// Fetch only the default branch from `origin` without prompting.
pub fn fetch_default_branch(repo: &Path, branch: &str) -> Result<(), String> {
    git_stdout(repo, &["fetch", "--no-tags", "origin", branch]).map(|_| ())
}

fn short_hash(s: &str) -> String {
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    format!("{:04x}", (h ^ (h >> 16)) & 0xffff)
}

fn bucket_dir(root: &Path, repo_name: &str, repo_path: &Path) -> PathBuf {
    let base_name = crate::names::slug(repo_name);
    let candidate = root.join(&base_name);
    if !candidate.exists() {
        return candidate;
    }
    let collision = std::fs::read_dir(&candidate)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .any(|p| main_repo_root(&p).is_some_and(|r| r != repo_path));
    if collision {
        root.join(format!("{base_name}-{}", short_hash(&repo_path.to_string_lossy())))
    } else {
        candidate
    }
}

fn unique(base: &Path, name: &str) -> PathBuf {
    let mut p = base.join(name);
    let mut n = 1;
    while p.exists() {
        n += 1;
        p = base.join(format!("{name}-{n}"));
    }
    p
}

/// Create a detached worktree under `root/<repo>/<slug>` from the latest
/// `origin/<default>` (falling back offline if `base_ref` already exists locally).
pub fn create_detached(root: &Path, repo: &Path, slug: Option<&str>) -> Result<CreatedWorktree, String> {
    let repo_path = main_repo_root(repo)
        .ok_or_else(|| format!("{} is not a git repository", repo.display()))?;
    let repo_name = repo_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "repo".into());

    let (remote_branch, mut base_ref) = default_remote_branch(&repo_path);
    let mut fetch_warning = None;

    if let Some(branch) = remote_branch.as_deref() {
        if let Err(err) = fetch_default_branch(&repo_path, branch) {
            let remote_ref = format!("refs/remotes/{base_ref}");
            if git_stdout(&repo_path, &["rev-parse", "--verify", "--quiet", &remote_ref]).is_ok() {
                fetch_warning = Some(format!("Offline — created from cached {base_ref}"));
            } else if git_stdout(&repo_path, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok() {
                fetch_warning = Some(format!("Offline — created from local HEAD ({err})"));
                base_ref = "HEAD".to_string();
            } else {
                return Err(format!("failed to fetch {base_ref}: {err}"));
            }
        }
    } else if git_stdout(&repo_path, &["remote", "get-url", "origin"]).is_ok() {
        // Repo has `origin` without origin/HEAD or origin/main/master cached yet; try fetching HEAD.
        let _ = git_stdout(&repo_path, &["fetch", "--no-tags", "origin"]);
        let (rb, br) = default_remote_branch(&repo_path);
        if rb.is_some() {
            base_ref = br;
        }
    }

    let bucket = bucket_dir(root, &repo_name, &repo_path);
    std::fs::create_dir_all(&bucket).map_err(|e| format!("{}: {e}", bucket.display()))?;

    let raw_slug = slug
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::names::slug)
        .unwrap_or_else(crate::folder::random_name);
    let dest = unique(&bucket, &raw_slug);

    let dest_str = dest.to_string_lossy().into_owned();
    git_stdout(&repo_path, &["worktree", "add", "--detach", &dest_str, &base_ref])?;

    let canonical_dest = std::fs::canonicalize(&dest).unwrap_or(dest);
    Ok(CreatedWorktree {
        path: canonical_dest,
        repo_path,
        repo_name,
        base_ref,
        fetch_warning,
    })
}

/// Inspect a worktree for dirty files, current branch, and unpushed/detached commits.
pub fn inspect(worktree_path: &Path, base_ref: &str) -> WorktreeStatus {
    if !worktree_path.exists() {
        return WorktreeStatus::default();
    }
    let dirty_files = git_stdout(worktree_path, &["status", "--porcelain"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let branch = git_stdout(worktree_path, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty());
    let rev_count = |range: &str| -> usize {
        git_stdout(worktree_path, &["rev-list", "--count", range])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    };
    let (unpushed_commits, detached_commits_ahead) = if branch.is_some() {
        let count = if git_stdout(worktree_path, &["rev-parse", "--verify", "--quiet", "@{u}"]).is_ok() {
            rev_count("@{u}..HEAD")
        } else {
            rev_count(&format!("{base_ref}..HEAD"))
        };
        (count, 0)
    } else {
        (0, rev_count(&format!("{base_ref}..HEAD")))
    };
    WorktreeStatus {
        dirty_files,
        unpushed_commits,
        detached_commits_ahead,
        branch,
    }
}

/// Remove a worktree from disk without deleting user-created branches.
pub fn remove(worktree_path: &Path, repo_path: &Path, force: bool) -> Result<(), String> {
    let home = crate::paths::home();
    if worktree_path.as_os_str().is_empty()
        || worktree_path == Path::new("/")
        || worktree_path == home
        || worktree_path == repo_path
    {
        return Err(format!("refusing to remove {}", worktree_path.display()));
    }
    if worktree_path.exists() {
        let wt_str = worktree_path.to_string_lossy().into_owned();
        if force {
            git_stdout(repo_path, &["worktree", "remove", "--force", &wt_str])?;
        } else {
            git_stdout(repo_path, &["worktree", "remove", &wt_str])?;
        }
    } else {
        let _ = git_stdout(repo_path, &["worktree", "prune"]);
    }
    if let Some(parent) = worktree_path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(())
}

/// Extract a Jira issue key (e.g. `PAY-1423`) from a git branch name.
pub fn jira_key_from_branch(branch: &str) -> Option<String> {
    let tokens = split_candidate_tokens(branch);
    // First pass: exact uppercase match (`PAY-1423`).
    for tok in &tokens {
        if is_jira_key(tok) {
            return Some(tok.clone());
        }
    }
    // Second pass: case-insensitive match excluding common git branch prefixes.
    const IGNORED_PREFIXES: &[&str] = &[
        "fix", "feat", "bug", "hotfix", "chore", "docs", "doc", "test", "tests", "pr", "mr",
        "ws", "rel", "release", "issue", "wip", "dev", "v1", "v2",
    ];
    for tok in tokens {
        let Some((prefix, num)) = tok.split_once('-') else {
            continue;
        };
        if prefix.len() < 2
            || prefix.len() > 10
            || num.is_empty()
            || !num.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let mut chars = prefix.chars();
        if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        if IGNORED_PREFIXES.contains(&prefix.to_ascii_lowercase().as_str()) {
            continue;
        }
        return Some(format!("{}-{num}", prefix.to_ascii_uppercase()));
    }
    None
}

fn split_candidate_tokens(branch: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in branch.split(['/', '.', ' ', '\t']) {
        if segment.is_empty() {
            continue;
        }
        out.push(segment.to_string());
        // Extract `<LETTERS_AND_DIGITS>-<DIGITS>` substrings separated by `-` or `_`.
        let bytes = segment.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'-' {
                    let dash = i;
                    i += 1;
                    let num_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i > num_start
                        && (i == bytes.len() || !bytes[i].is_ascii_alphanumeric())
                    {
                        out.push(segment[start..i].to_string());
                        continue;
                    }
                    i = dash + 1;
                    continue;
                }
            } else {
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jira_keys_from_branches() {
        assert_eq!(
            jira_key_from_branch("PAY-1423-fix-zoom").as_deref(),
            Some("PAY-1423")
        );
        assert_eq!(
            jira_key_from_branch("feat/PAY-1423/bar").as_deref(),
            Some("PAY-1423")
        );
        assert_eq!(
            jira_key_from_branch("pay-1423-fix").as_deref(),
            Some("PAY-1423")
        );
        assert_eq!(
            jira_key_from_branch("ABRO_2-99-test").as_deref(),
            Some("ABRO_2-99")
        );
        assert_eq!(jira_key_from_branch("fix-123"), None);
        assert_eq!(jira_key_from_branch("ws/amber-fox"), None);
        assert_eq!(jira_key_from_branch("main"), None);
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn detached_worktree_lifecycle() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("abromux-wt-test-{stamp}"));
        let bare = tmp.join("origin.git");
        let work = tmp.join("seed");
        let clone = tmp.join("my-repo");
        let wt_root = tmp.join("worktrees");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();

        git(&bare, &["init", "--bare", "-b", "main"]);
        git(&work, &["init", "-b", "main"]);
        std::fs::write(work.join("README.md"), "one\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "initial"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&work, &["push", "-u", "origin", "main"]);

        let out = Command::new("git")
            .args(["clone", bare.to_str().unwrap(), clone.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(out.status.success());

        // Advance origin/main behind the local clone.
        std::fs::write(work.join("README.md"), "two\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "second"]);
        git(&work, &["push", "origin", "main"]);
        let expected_sha = git(&work, &["rev-parse", "HEAD"]);

        let branches_before = git(&clone, &["branch", "--list"]);
        let created = create_detached(&wt_root, &clone, Some("first-task")).unwrap();
        assert_eq!(created.repo_name, "my-repo");
        assert_eq!(created.base_ref, "origin/main");
        assert!(created.fetch_warning.is_none());
        assert_eq!(git(&created.path, &["rev-parse", "HEAD"]), expected_sha);
        assert!(
            git_stdout(&created.path, &["symbolic-ref", "--short", "-q", "HEAD"]).is_err(),
            "new worktree must start detached"
        );
        assert_eq!(
            git(&clone, &["branch", "--list"]),
            branches_before,
            "detached worktree must not create local branches"
        );
        assert_eq!(
            main_repo_root(&created.path).unwrap(),
            std::fs::canonicalize(&clone).unwrap()
        );

        let clean = inspect(&created.path, &created.base_ref);
        assert_eq!(clean.dirty_files, 0);
        assert_eq!(clean.unpushed_commits, 0);
        assert_eq!(clean.detached_commits_ahead, 0);
        assert!(clean.branch.is_none());
        assert!(!clean.has_unsaved_work());

        // Dirty file detection.
        std::fs::write(created.path.join("scratch.txt"), "hi").unwrap();
        let dirty = inspect(&created.path, &created.base_ref);
        assert_eq!(dirty.dirty_files, 1);
        assert!(dirty.has_unsaved_work());

        // Switching to a Jira branch and committing preserves the branch on remove.
        git(&created.path, &["switch", "-c", "PAY-1423-demo"]);
        git(&created.path, &["add", "scratch.txt"]);
        git(&created.path, &["commit", "-m", "work"]);
        let branched = inspect(&created.path, &created.base_ref);
        assert_eq!(branched.dirty_files, 0);
        assert_eq!(branched.branch.as_deref(), Some("PAY-1423-demo"));
        assert_eq!(branched.unpushed_commits, 1);
        assert!(branched.has_unsaved_work());

        remove(&created.path, &created.repo_path, true).unwrap();
        assert!(!created.path.exists());
        assert!(git(&clone, &["branch", "--list", "PAY-1423-demo"]).contains("PAY-1423-demo"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
