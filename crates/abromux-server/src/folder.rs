//! Workspace folders on the server's machine (docs/server-plan.md, phase
//! 2): the app's workspace folders (`abromux_core::folder`: the same files,
//! the same rules), made, filled and removed where the workspace's
//! terminals run. For a workspace on a VPS, its folder and the worktrees in
//! it are the VPS's.
//!
//! `abromux-server folder new|add|list|all|path|root|remove`, and
//! `{"op":"folder","args":[..]}` on the server's socket (what the app's
//! `new-workspace --host H --folder NAME` asks of H).

use abromux_core::folder;
use std::path::PathBuf;

/// Where folders go: `$ABROMUX_WORKSPACES_DIR`, else `~/.abromux/ws`.
pub fn root() -> PathBuf {
    folder::root(None, abromux_core::paths::home().join(".abromux/ws"))
}

/// `folder <args>`: the command's output lines, or why not.
pub fn command(args: &[String]) -> Result<Vec<String>, String> {
    let flag = |name: &str| args.iter().position(|a| a == name);
    let value = |name: &str| flag(name).and_then(|i| args.get(i + 1)).map(String::as_str);
    let words: Vec<&str> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && !(*i > 0 && args[i - 1] == "--branch"))
        .map(|(_, a)| a.as_str())
        .collect();
    match words.first().copied().unwrap_or("path") {
        "new" => {
            let name = words
                .get(1..)
                .map(|w| w.join(" "))
                .filter(|n| !n.is_empty())
                .ok_or("folder new: missing <name>")?;
            let dir = folder::create(&root(), &name, folder::AGENTS_MD)?;
            Ok(vec![dir.display().to_string()])
        }
        "add" => {
            let src = words.get(1).ok_or("folder add: missing <path>")?;
            let src = abromux_core::paths::expand_tilde(src);
            let c = folder::add(&folder::current()?, &src, value("--branch"))?;
            Ok(vec![format!(
                "OK {} ({})",
                c.path,
                c.branch
                    .as_deref()
                    .map_or("a copy".into(), |b| format!("worktree on {b}"))
            )])
        }
        "list" => {
            let ws = folder::current()?;
            let meta = folder::read_meta(&ws).unwrap_or_default();
            Ok(meta
                .checkouts
                .iter()
                .map(|c| {
                    format!(
                        "{}  {}  from {}",
                        c.path,
                        c.branch
                            .as_deref()
                            .map_or("copy".into(), |b| format!("worktree {b}")),
                        c.source
                    )
                })
                .collect())
        }
        "all" => Ok(folder::list(&root())
            .into_iter()
            .map(|(p, m)| format!("{}  {}", p.display(), m.name))
            .collect()),
        "path" => Ok(vec![folder::current()?.display().to_string()]),
        "root" => Ok(vec![root().display().to_string()]),
        "remove" => {
            let ws = match words.get(1) {
                Some(p) => abromux_core::paths::expand_tilde(p),
                None => folder::current()?,
            };
            folder::remove(&ws, flag("--force").is_some())
        }
        other => Err(format!(
            "folder: unknown command {other:?} (new, add, list, all, path, root, remove)"
        )),
    }
}
