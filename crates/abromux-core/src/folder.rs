//! Workspace folders (⇧⌘I): a workspace with a folder of its own, a scoped
//! place for an agent to work in, and its cleanup (⇧⌘X). Projects from
//! elsewhere on the machine are checked out into it: a git worktree for a
//! repo (`abromux folder add <repo>`), a copy for anything else.
//!
//! The folder is the source of truth: `.abromux/workspace.json` names it and
//! lists what was checked out, and an `AGENTS.md` (with a `CLAUDE.md` that
//! imports it) tells the agent how to work there.
//!
//! Files and git only, so the app, the CLI (with or without the app) and
//! `abromux-server` (folders on another machine) all use this one copy.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const META: &str = ".abromux/workspace.json";
/// Where agents write down what they made outside the folder, for cleanup.
pub const LEDGER: &str = ".abromux/resources.md";
/// The cleanup instructions, written when cleanup starts.
pub const CLEANUP: &str = ".abromux/cleanup.md";
/// What the cleanup agent is told: its one argument.
pub const ASK: &str = "Read .abromux/cleanup.md and follow it.";

/// The AGENTS.md a new folder gets, unless the user has their own.
pub const AGENTS_MD: &str = include_str!("folder/agents.md");
/// The cleanup instructions, unless the user has their own.
pub const CLEANUP_MD: &str = include_str!("folder/cleanup.md");

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct Meta {
    /// The name it was made with. Renaming the workspace later doesn't move
    /// the folder: shells and worktrees point into it.
    #[serde(default)]
    pub name: String,
    /// Seconds since the epoch.
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub checkouts: Vec<Checkout>,
    /// Fields this version doesn't know, kept when the file is rewritten.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Checkout {
    /// The folder in the workspace, relative to it.
    pub path: String,
    /// Where it came from: the repo's top level, or the copied folder.
    pub source: String,
    /// The worktree's branch; None for a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `add` made the branch (it didn't exist before), so removing the
    /// workspace may delete it once it's merged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_branch: bool,
}

pub use crate::names::slug;

/// Where folders go: `$ABROMUX_WORKSPACES_DIR`, else `configured` (the
/// app's `app.workspaceFoldersDirectory`; `~` works), else `default`.
pub fn root(configured: Option<&str>, default: PathBuf) -> PathBuf {
    let env = std::env::var("ABROMUX_WORKSPACES_DIR").ok();
    [env.as_deref(), configured]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(crate::paths::expand_tilde)
        .unwrap_or(default)
}

/// `base/name`, or `base/name-2`, `-3`… if that's taken.
fn unique(base: &Path, name: &str) -> PathBuf {
    let mut p = base.join(name);
    let mut n = 1;
    while p.exists() {
        n += 1;
        p = base.join(format!("{name}-{n}"));
    }
    p
}

pub fn read_meta(dir: &Path) -> Option<Meta> {
    serde_json::from_slice(&std::fs::read(dir.join(META)).ok()?).ok()
}

/// `dir` is a workspace folder (holds its META).
pub fn is_folder(dir: &Path) -> bool {
    dir.join(META).is_file()
}

fn write_meta(dir: &Path, meta: &Meta) -> Result<(), String> {
    std::fs::create_dir_all(dir.join(".abromux")).map_err(|e| e.to_string())?;
    let mut text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    text.push('\n');
    std::fs::write(dir.join(META), text).map_err(|e| format!("{}: {e}", dir.display()))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A new folder for `name` under `base`, with `agents_md` as its AGENTS.md:
/// its path.
pub fn create(base: &Path, name: &str, agents_md: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(base).map_err(|e| format!("{}: {e}", base.display()))?;
    let dir = unique(base, &slug(name));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let meta = Meta {
        name: name.into(),
        created: now(),
        ..Default::default()
    };
    write_meta(&dir, &meta)?;
    let w = |f: &str, t: &str| std::fs::write(dir.join(f), t).map_err(|e| format!("{f}: {e}"));
    w("AGENTS.md", agents_md)?;
    w("CLAUDE.md", "@AGENTS.md\n")?;
    Ok(dir)
}

/// The folder `path` is in: the nearest one holding its META.
pub fn find(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|p| is_folder(p))
        .map(Path::to_path_buf)
}

/// The folder this shell is in: `$ABROMUX_WORKSPACE_DIR`, else the one the
/// current folder is in.
pub fn current() -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("ABROMUX_WORKSPACE_DIR").filter(|d| !d.is_empty()) {
        return Ok(d.into());
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    find(&cwd).ok_or_else(|| {
        "not in a workspace folder (make one with New Workspace Folder…, ⇧⌘I)".into()
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("git {} failed", args.first().unwrap_or(&""))
        } else {
            err
        })
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Check `source` out into folder `ws`: a worktree on `branch` (default
/// `ws/<folder>`) for a git repo, a copy for anything else.
pub fn add(ws: &Path, source: &Path, branch: Option<&str>) -> Result<Checkout, String> {
    let mut meta =
        read_meta(ws).ok_or_else(|| format!("{}: not a workspace folder", ws.display()))?;
    let src = source
        .canonicalize()
        .map_err(|e| format!("{}: {e}", source.display()))?;
    let ws_real = ws.canonicalize().unwrap_or_else(|_| ws.to_path_buf());
    if src.starts_with(&ws_real) {
        return Err(format!("{} is already in this workspace", src.display()));
    }
    let top = git(&src, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from);
    let from = top.clone().unwrap_or_else(|| src.clone());
    let dest = unique(ws, &file_name(&from));
    let mut c = Checkout {
        path: file_name(&dest),
        source: from.to_string_lossy().into_owned(),
        branch: None,
        new_branch: false,
    };
    if let Some(top) = &top {
        let branch = branch
            .map(String::from)
            .unwrap_or_else(|| format!("ws/{}", file_name(ws)));
        let had = git(
            top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok();
        let d = dest.to_string_lossy();
        if had {
            git(top, &["worktree", "add", &d, &branch])?;
        } else {
            git(top, &["worktree", "add", "-b", &branch, &d])?;
        }
        c.branch = Some(branch);
        c.new_branch = !had;
    } else {
        let st = Command::new("/bin/cp")
            .arg("-Rp")
            .arg(&src)
            .arg(&dest)
            .status()
            .map_err(|e| format!("cp: {e}"))?;
        if !st.success() {
            return Err(format!("cp {}: {st}", src.display()));
        }
    }
    meta.checkouts.push(c.clone());
    write_meta(ws, &meta)?;
    Ok(c)
}

/// The name Docker resources of `ws` go by: its folder's name. It's the
/// workspace's `COMPOSE_PROJECT_NAME`.
pub fn tag(ws: &Path) -> String {
    slug(&file_name(ws))
}

/// Docker containers, volumes and networks of `ws` (labelled
/// `abromux.workspace=<tag>` or in compose project `<tag>`), a line each;
/// Err and why when Docker isn't there or isn't running.
pub fn docker_resources(ws: &Path) -> Result<Vec<String>, String> {
    let tag = tag(ws);
    let kinds: [(&str, &[&str], &str); 3] = [
        (
            "container",
            &["ps", "-a"],
            "{{.Names}}  {{.Image}}  {{.Status}}",
        ),
        ("volume", &["volume", "ls"], "{{.Name}}"),
        ("network", &["network", "ls"], "{{.Name}}"),
    ];
    let mut out: Vec<String> = vec![];
    for (kind, args, format) in kinds {
        for label in ["abromux.workspace", "com.docker.compose.project"] {
            let filter = format!("label={label}={tag}");
            let o = Command::new("docker")
                .args(args)
                .args(["--filter", &filter, "--format", format])
                .output()
                .map_err(|e| format!("docker: {e}"))?;
            if !o.status.success() {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                return Err(if err.is_empty() {
                    "docker failed".into()
                } else {
                    err
                });
            }
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                let line = format!("{kind} {}", line.trim());
                if !out.contains(&line) {
                    out.push(line);
                }
            }
        }
    }
    Ok(out)
}

/// Why removing `ws` would lose work: its worktrees' uncommitted files.
pub fn blockers(ws: &Path) -> Vec<String> {
    let meta = read_meta(ws).unwrap_or_default();
    meta.checkouts
        .iter()
        .filter(|c| c.branch.is_some())
        .filter_map(|c| {
            let n = git(&ws.join(&c.path), &["status", "--porcelain"])
                .ok()?
                .lines()
                .count();
            (n > 0).then(|| format!("{}: {n} uncommitted or untracked file(s)", c.path))
        })
        .collect()
}

/// Delete folder `ws`: each worktree out of its repo (and the branch `add`
/// made for it, if merged), then the folder. Without `force` it refuses
/// while a worktree has changes. What it did, a line each.
pub fn remove(ws: &Path, force: bool) -> Result<Vec<String>, String> {
    if ws.as_os_str().is_empty() || ws == Path::new("/") || ws == crate::paths::home() {
        return Err(format!("{}: won't delete that", ws.display()));
    }
    let meta = read_meta(ws).ok_or_else(|| format!("{}: not a workspace folder", ws.display()))?;
    if !force {
        let b = blockers(ws);
        if !b.is_empty() {
            return Err(format!(
                "work would be lost (commit it, or --force to drop it):\n  {}",
                b.join("\n  ")
            ));
        }
    }
    let mut done = vec![];
    for c in &meta.checkouts {
        let path = &c.path;
        let source = Path::new(&c.source);
        let Some(branch) = &c.branch else {
            done.push(format!("{path}: deleted (a copy of {})", source.display()));
            continue;
        };
        if !source.is_dir() {
            done.push(format!(
                "{path}: {} is gone, deleted its files",
                source.display()
            ));
            continue;
        }
        let wt = ws.join(path);
        if wt.exists() {
            let wt = wt.to_string_lossy();
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(&wt);
            git(source, &args).map_err(|e| format!("{path}: {e}"))?;
        } else {
            let _ = git(source, &["worktree", "prune"]);
        }
        let note = if !c.new_branch {
            format!("kept branch {branch} (it was there before)")
        } else if git(source, &["branch", "-d", branch]).is_ok() {
            format!("deleted branch {branch} (merged)")
        } else {
            format!("kept branch {branch} (not merged)")
        };
        done.push(format!(
            "{path}: removed the worktree from {}, {note}",
            source.display()
        ));
    }
    std::fs::remove_dir_all(ws).map_err(|e| format!("{}: {e}", ws.display()))?;
    done.push(format!("deleted {}", ws.display()));
    Ok(done)
}

/// Every folder under `root`, oldest first.
pub fn list(root: &Path) -> Vec<(PathBuf, Meta)> {
    let mut out: Vec<(PathBuf, Meta)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read_meta(&e.path()).map(|m| (e.path(), m)))
        .collect();
    out.sort_by(|(p, m), (q, n)| (m.created, p).cmp(&(n.created, q)));
    out
}

/// Git repos right under the usual project folders.
pub fn known_repos() -> Vec<PathBuf> {
    let home = crate::paths::home();
    let mut out = vec![];
    for r in ["repos", "src", "code", "projects", "dev", "Developer"] {
        let mut found: Vec<PathBuf> = std::fs::read_dir(home.join(r))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join(".git").exists())
            .collect();
        found.sort();
        out.extend(found);
    }
    out
}

/// Write the cleanup instructions into `ws`.
pub fn write_cleanup(ws: &Path, cleanup_md: &str) -> Result<(), String> {
    std::fs::create_dir_all(ws.join(".abromux")).map_err(|e| e.to_string())?;
    std::fs::write(ws.join(CLEANUP), cleanup_md).map_err(|e| format!("{CLEANUP}: {e}"))
}

const ADJ: &[&str] = &[
    "amber", "brave", "calm", "crisp", "dusty", "eager", "fuzzy", "gentle", "hidden", "jolly",
    "keen", "lively", "mellow", "nimble", "quiet", "rapid", "rusty", "silent", "sunny", "swift",
    "tidy", "vivid", "witty", "zesty",
];
const NOUN: &[&str] = &[
    "anchor", "badger", "beacon", "canyon", "comet", "falcon", "garden", "harbor", "island",
    "lantern", "meadow", "otter", "pebble", "quarry", "river", "summit", "thicket", "tundra",
    "valley", "willow", "orchard", "glacier", "ember", "forge",
];

/// A name like `quiet-amber-falcon`, for a workspace not named yet.
pub fn random_name() -> String {
    let mut b = [0u8; 3];
    if getrandom::getrandom(&mut b).is_err() {
        let n = now() as u8;
        b = [n, n.wrapping_mul(7), n.wrapping_mul(13)];
    }
    let pick = |list: &[&'static str], i: u8| list[i as usize % list.len()];
    format!(
        "{}-{}-{}",
        pick(ADJ, b[0]),
        pick(ADJ, b[1]),
        pick(NOUN, b[2])
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("abx-folder-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base.canonicalize().unwrap()
    }

    fn repo(at: &Path) -> PathBuf {
        let repo = at.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let g = |args: &[&str]| git(&repo, args).unwrap();
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README"), "hi\n").unwrap();
        g(&["add", "."]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "first",
        ]);
        repo
    }

    #[test]
    fn a_folder_with_a_worktree_comes_and_goes() {
        let base = temp("wt");
        let root = base.join("ws");
        let repo = repo(&base);

        let ws = create(&root, "Fix the Login!", AGENTS_MD).unwrap();
        assert_eq!(ws.file_name().unwrap(), "fix-the-login");
        assert!(is_folder(&ws));
        assert_eq!(read_meta(&ws).unwrap().name, "Fix the Login!");
        assert!(
            std::fs::read_to_string(ws.join("AGENTS.md"))
                .unwrap()
                .contains("abromux folder add")
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );
        let other = create(&root, "Fix the Login!", AGENTS_MD).unwrap();
        assert_eq!(other.file_name().unwrap(), "fix-the-login-2");
        assert_eq!(find(&ws.join(".abromux")).as_deref(), Some(ws.as_path()));

        let c = add(&ws, &repo, None).unwrap();
        assert_eq!(c.branch.as_deref(), Some("ws/fix-the-login"));
        assert!(c.new_branch);
        assert!(ws.join("repo/README").exists());
        assert_eq!(read_meta(&ws).unwrap().checkouts, vec![c]);
        assert!(add(&ws, &ws.join("repo"), None).is_err(), "already in it");

        // Uncommitted work holds the removal back.
        std::fs::write(ws.join("repo/new.txt"), "x").unwrap();
        assert_eq!(blockers(&ws).len(), 1);
        assert!(
            remove(&ws, false)
                .unwrap_err()
                .contains("work would be lost")
        );
        std::fs::remove_file(ws.join("repo/new.txt")).unwrap();
        let done = remove(&ws, false).unwrap();
        assert!(
            done.iter()
                .any(|l| l.contains("deleted branch ws/fix-the-login (merged)")),
            "{done:?}"
        );
        assert!(!ws.exists());
        let left = list(&root);
        assert_eq!(left.len(), 1, "the other one is still there");
        assert_eq!(left[0].0, other);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn branches_it_did_not_make_or_are_unmerged_stay() {
        let base = temp("branches");
        let root = base.join("ws");
        let repo = repo(&base);
        git(&repo, &["branch", "mine"]).unwrap();

        let ws = create(&root, "keep", AGENTS_MD).unwrap();
        let c = add(&ws, &repo, Some("mine")).unwrap();
        assert!(!c.new_branch);
        let done = remove(&ws, false).unwrap();
        assert!(
            done.iter()
                .any(|l| l.contains("kept branch mine (it was there before)"))
        );
        assert!(git(&repo, &["rev-parse", "--verify", "mine"]).is_ok());

        let ws = create(&root, "unmerged", AGENTS_MD).unwrap();
        add(&ws, &repo, None).unwrap();
        let wt = ws.join("repo");
        std::fs::write(wt.join("x"), "x").unwrap();
        git(&wt, &["add", "."]).unwrap();
        git(
            &wt,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "x",
            ],
        )
        .unwrap();
        let done = remove(&ws, false).unwrap();
        assert!(
            done.iter()
                .any(|l| l.contains("kept branch ws/unmerged (not merged)")),
            "{done:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_folder_that_is_not_a_repo_is_copied() {
        let base = temp("copy");
        let src = base.join("notes");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        let ws = create(&base.join("ws"), "copy", AGENTS_MD).unwrap();
        let c = add(&ws, &src, None).unwrap();
        assert_eq!(c.branch, None);
        assert_eq!(
            std::fs::read_to_string(ws.join("notes/a.txt")).unwrap(),
            "a"
        );
        let done = remove(&ws, false).unwrap();
        assert!(done[0].contains("deleted (a copy of"), "{done:?}");
        assert!(src.join("a.txt").exists(), "the original stays");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unknown_meta_fields_are_kept() {
        let base = temp("meta");
        let ws = create(&base.join("ws"), "m", AGENTS_MD).unwrap();
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(ws.join(META)).unwrap()).unwrap();
        v["later"] = serde_json::json!(1);
        std::fs::write(ws.join(META), v.to_string()).unwrap();
        let src = base.join("plain");
        std::fs::create_dir_all(&src).unwrap();
        add(&ws, &src, None).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(ws.join(META)).unwrap()).unwrap();
        assert_eq!(v["later"], 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn names_and_texts() {
        assert_eq!(slug("Quiet Amber!"), "quiet-amber");
        assert_eq!(slug("!!!"), "workspace");
        assert_eq!(random_name().split('-').count(), 3);
        assert!(AGENTS_MD.starts_with("# AbroMux workspace"));
        assert!(CLEANUP_MD.contains("abromux folder remove"));
        assert_eq!(
            root(Some(" /x/y "), PathBuf::from("/d")),
            if std::env::var("ABROMUX_WORKSPACES_DIR").is_ok_and(|v| !v.trim().is_empty()) {
                root(None, PathBuf::from("/d"))
            } else {
                PathBuf::from("/x/y")
            }
        );
        assert!(remove(Path::new("/"), true).is_err());
    }
}
