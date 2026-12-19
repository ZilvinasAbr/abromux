//! Where abromux keeps its files: the home folder, and each channel's
//! support folder, runtime folder (sockets), state folder (prefs, logs) and
//! workspace folders (see [`crate::channel`]). On macOS the first three are
//! one; on Linux they're the XDG ones.

use crate::channel::flavor;
pub use abromux_core::paths::{home, home_var};
use std::path::PathBuf;

/// `~/Library/Application Support/abromux` on macOS, `$XDG_DATA_HOME/abromux`
/// (`~/.local/share/abromux`) on Linux; or `abromux-nightly`, or
/// `abromux-nightly-<name>`.
pub fn support_dir() -> PathBuf {
    support_dir_of(flavor())
}

/// The support folder of another channel, by name: `stable`, `nightly` or
/// `nightly-<name>`. None for anything else.
pub fn support_dir_named(channel: &str) -> Option<PathBuf> {
    match channel {
        "stable" => Some(support_dir_of(None)),
        "nightly" => Some(support_dir_of(Some(""))),
        c => c
            .strip_prefix("nightly-")
            .filter(|n| !n.is_empty())
            .map(|n| support_dir_of(Some(n))),
    }
}

/// Where workspace folders (⇧⌘I) live unless `app.workspaceFoldersDirectory`
/// says otherwise: `~/.abromux/ws`, or `~/.abromux/ws-nightly` /
/// `ws-nightly-<name>`, so channels keep apart. No space in it: shells and
/// agents trip on those.
pub fn workspaces_dir() -> PathBuf {
    let dir = match flavor() {
        None => "ws".into(),
        Some("") => "ws-nightly".into(),
        Some(name) => format!("ws-nightly-{name}"),
    };
    home().join(".abromux").join(dir)
}

/// Where single-repo worktrees (⇧⌘N) live unless `app.worktreesDirectory`
/// says otherwise: `~/.abromux/worktrees`, or `~/.abromux/worktrees-nightly` /
/// `worktrees-nightly-<name>`, so channels keep apart.
pub fn worktrees_dir() -> PathBuf {
    worktrees_dir_for(flavor())
}

fn worktrees_dir_for(flavor: Option<&str>) -> PathBuf {
    let dir = match flavor {
        None => "worktrees".into(),
        Some("") => "worktrees-nightly".into(),
        Some(name) => format!("worktrees-nightly-{name}"),
    };
    home().join(".abromux").join(dir)
}

fn support_dir_of(flavor: Option<&str>) -> PathBuf {
    base().join(dir_name(flavor))
}

/// `abromux`, `abromux-nightly` or `abromux-nightly-<name>`.
fn dir_name(flavor: Option<&str>) -> String {
    match flavor {
        None => "abromux".into(),
        Some("") => "abromux-nightly".into(),
        Some(name) => format!("abromux-nightly-{name}"),
    }
}

/// Where the app's sockets go (the control socket, the holder's): the
/// support folder on macOS; on Linux `$XDG_RUNTIME_DIR/abromux` (or
/// `abromux-nightly`, ...), the session's private tmpfs, or the support
/// folder without one.
pub fn runtime_dir() -> PathBuf {
    if cfg!(target_os = "linux")
        && let Some(dir) = xdg("XDG_RUNTIME_DIR")
    {
        return dir.join(dir_name(flavor()));
    }
    support_dir()
}

/// Where the app keeps state that isn't worth backing up, such as prefs and
/// logs: the support folder on macOS; on Linux `$XDG_STATE_HOME/abromux`
/// (`~/.local/state/abromux`, or `abromux-nightly`, ...).
pub fn state_dir() -> PathBuf {
    if cfg!(target_os = "linux") {
        let base = xdg("XDG_STATE_HOME").unwrap_or_else(|| home().join(".local/state"));
        return base.join(dir_name(flavor()));
    }
    support_dir()
}

/// An XDG base directory variable, if set to an absolute path.
fn xdg(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[cfg(target_os = "macos")]
fn base() -> PathBuf {
    home().join("Library/Application Support")
}

#[cfg(target_os = "linux")]
fn base() -> PathBuf {
    xdg("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_channels() {
        let name = |c: &str| support_dir_named(c).map(|p| p.file_name().unwrap().to_owned());
        assert_eq!(name("stable").unwrap(), "abromux");
        assert_eq!(name("nightly").unwrap(), "abromux-nightly");
        assert_eq!(name("nightly-zoom").unwrap(), "abromux-nightly-zoom");
        assert!(name("nightly-").is_none() && name("./x.json").is_none());
    }

    #[test]
    fn worktree_channels() {
        assert_eq!(
            worktrees_dir_for(None).file_name().unwrap(),
            "worktrees"
        );
        assert_eq!(
            worktrees_dir_for(Some("")).file_name().unwrap(),
            "worktrees-nightly"
        );
        assert_eq!(
            worktrees_dir_for(Some("worktree")).file_name().unwrap(),
            "worktrees-nightly-worktree"
        );
    }
}
