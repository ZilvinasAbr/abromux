//! Single-repo git worktree workspaces (⇧⌘N): repository discovery, recent
//! projects list, detached worktree launch from `origin/<default>`, and
//! effective Jira/MR resolution.

use crate::{AbroMux, channel, settings::Settings};
use abromux_core::{
    links::{MrKey, is_jira_key},
    session::WorktreeState,
    worktree as core,
};
use gpui::{App, Context, Window};
use gpui_component::{WindowExt as _, notification::Notification};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 20;

#[derive(Clone, Debug)]
pub struct RepoChoice {
    pub name: String,
    pub path: PathBuf,
    pub is_recent: bool,
    pub is_current: bool,
    pub active_worktrees: usize,
}

pub fn root(cx: &App) -> PathBuf {
    root_from_settings(cx.global::<Settings>())
}

pub fn root_from_settings(s: &Settings) -> PathBuf {
    core::root(s.app.worktrees_directory.as_deref(), channel::worktrees_dir())
}

fn recent_path() -> PathBuf {
    channel::state_dir().join("recent-repos.json")
}

pub fn load_recent() -> Vec<PathBuf> {
    let Ok(bytes) = std::fs::read(recent_path()) else {
        return vec![];
    };
    let Ok(list) = serde_json::from_slice::<Vec<String>>(&bytes) else {
        return vec![];
    };
    list.into_iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect()
}

pub fn record_recent(repo: &Path) {
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut list: Vec<PathBuf> = load_recent()
        .into_iter()
        .filter(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) != canon)
        .collect();
    list.insert(0, canon);
    list.truncate(MAX_RECENT);
    let path = recent_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let strings: Vec<String> = list
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&strings) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, format!("{json}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn discover_repos(current_cwd: Option<&str>, active_worktree_repos: &[String]) -> Vec<RepoChoice> {
    let current_repo = current_cwd
        .map(Path::new)
        .and_then(core::main_repo_root)
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p));

    let mut counts: HashMap<PathBuf, usize> = HashMap::new();
    for raw in active_worktree_repos {
        let p = PathBuf::from(raw);
        let key = std::fs::canonicalize(&p).unwrap_or(p);
        *counts.entry(key).or_insert(0) += 1;
    }

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();
    let push_repo = |path: PathBuf,
                     is_recent: bool,
                     seen: &mut HashSet<PathBuf>,
                     out: &mut Vec<RepoChoice>| {
        let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon.clone()) {
            return;
        }
        let name = canon
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| canon.to_string_lossy().into_owned());
        let is_current = current_repo.as_ref().is_some_and(|c| c == &canon);
        let active_worktrees = counts.get(&canon).copied().unwrap_or(0);
        out.push(RepoChoice {
            name,
            path: canon,
            is_recent,
            is_current,
            active_worktrees,
        });
    };

    for p in load_recent() {
        push_repo(p, true, &mut seen, &mut out);
    }
    if let Some(cur) = current_repo.clone() {
        push_repo(cur, false, &mut seen, &mut out);
    }
    for p in abromux_core::folder::known_repos() {
        push_repo(p, false, &mut seen, &mut out);
    }
    out
}

impl AbroMux {
    pub(crate) fn launch_worktree_workspace(
        &mut self,
        repo_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root_dir = root(cx);
        let repo_label = repo_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| repo_path.to_string_lossy().into_owned());
        window.push_notification(
            Notification::info(format!("Creating worktree for {repo_label}…")),
            cx,
        );
        let task = cx.background_executor().spawn(async move {
            record_recent(&repo_path);
            core::create_detached(&root_dir, &repo_path, None)
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(created) => {
                    let cwd = created.path.to_string_lossy().into_owned();
                    let wi = this.create_workspace(Some(cwd), true, window, cx);
                    if let Some(ws) = this.workspaces.get_mut(wi) {
                        ws.auto_title = Some(created.repo_name.clone());
                        ws.worktree = Some(WorktreeState {
                            repo_name: created.repo_name.clone(),
                            repo_path: created.repo_path.to_string_lossy().into_owned(),
                            path: created.path.to_string_lossy().into_owned(),
                            base_ref: created.base_ref.clone(),
                        });
                    }
                    if let Some(warn) = created.fetch_warning {
                        window.push_notification(Notification::warning(warn), cx);
                    }
                    this.sync_mr_workspaces(cx);
                    this.sync_jira_watched(cx);
                    cx.notify();
                }
                Err(err) => {
                    window.push_notification(
                        Notification::error(err).title("Couldn't create worktree"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_main_repo_workspace(
        &mut self,
        repo_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved = core::main_repo_root(&repo_path).unwrap_or(repo_path);
        let path_for_recent = resolved.clone();
        cx.background_executor()
            .spawn(async move { record_recent(&path_for_recent) })
            .detach();
        self.new_workspace(Some(resolved.to_string_lossy().into_owned()), window, cx);
    }

    /// Resolve the single GitLab MR key for a worktree workspace: manual override
    /// (unless explicitly unlinked via `Some("")`) else auto-matched MR.
    pub(crate) fn effective_mr_key(
        &self,
        ws: &crate::workspace::Workspace,
        cx: &App,
    ) -> Option<MrKey> {
        if let Some(override_str) = ws.mr_key.as_deref() {
            if override_str.is_empty() {
                return None;
            }
            return MrKey::parse(override_str);
        }
        let st = crate::gitlab::store(cx).read(cx);
        st.pinned.get(&ws.id)?.first().cloned()
    }

    /// Resolve a web URL for `key` on `ws`, even when the GitLab plugin is
    /// disabled or `gitlab.openLinks` is off.
    pub(crate) fn mr_web_url(
        &self,
        ws: &crate::workspace::Workspace,
        key: &MrKey,
        cx: &App,
    ) -> Option<String> {
        if let Some(raw) = ws.mr_key.as_deref() {
            let trimmed = raw.trim();
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && MrKey::parse(trimmed).as_ref() == Some(key)
            {
                return Some(trimmed.to_string());
            }
        }
        let st = crate::gitlab::store(cx).read(cx);
        if let Some(url) = st
            .mrs
            .get(key)
            .and_then(|m| m.light.as_ref())
            .map(|l| l.web_url.clone())
            .filter(|u| !u.is_empty())
        {
            return Some(url);
        }
        if !st.host.is_empty() {
            return Some(st.web_url(key));
        }
        if let Some(origin) = cx
            .global::<Settings>()
            .plugin_section("gitlab")
            .and_then(|v| v.get("host"))
            .and_then(|v| v.as_str())
            .and_then(abromux_core::links::origin)
        {
            return Some(format!(
                "{}/{}/-/merge_requests/{}",
                origin.trim_end_matches('/'),
                key.project,
                key.iid
            ));
        }
        let wt = ws.worktree.as_ref()?;
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&wt.path)
            .args(["remote", "get-url", "origin"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let remote = String::from_utf8_lossy(&out.stdout);
        let origin = remote_url_to_web_origin(remote.trim())?;
        Some(format!(
            "{}/{}/-/merge_requests/{}",
            origin.trim_end_matches('/'),
            key.project,
            key.iid
        ))
    }

    /// Resolve the single Jira ticket key for a worktree workspace:
    /// 1) manual override (unless `Some("")` unlinked)
    /// 2) current git branch name (`PAY-1423-...`)
    /// 3) linked MR title (`PAY-1423: ...`).
    pub(crate) fn effective_jira_key(
        &self,
        ws: &crate::workspace::Workspace,
        cx: &App,
    ) -> Option<String> {
        if let Some(override_key) = ws.jira_key.as_deref() {
            if override_key.is_empty() {
                return None;
            }
            return Some(override_key.to_string());
        }
        let wt = ws.worktree.as_ref()?;
        if let Some(crate::workspace::Head::Branch(branch)) = self.git_head(&wt.path)
            && let Some(key) = core::jira_key_from_branch(&branch)
        {
            return Some(key);
        }
        if let Some(mr_key) = self.effective_mr_key(ws, cx) {
            let st = crate::gitlab::store(cx).read(cx);
            if let Some(title) = st
                .mrs
                .get(&mr_key)
                .and_then(|m| m.light.as_ref())
                .map(|l| l.title.as_str())
                && let Some(range) = abromux_plugin::jira_keys(title).into_iter().next()
            {
                return Some(title[range].to_string());
            }
        }
        None
    }

    /// Push all currently linked/detected worktree Jira keys to `JiraStore`.
    pub(crate) fn sync_jira_watched(&self, cx: &mut App) {
        let keys: BTreeSet<String> = self
            .workspaces
            .iter()
            .filter(|ws| ws.worktree.is_some())
            .filter_map(|ws| self.effective_jira_key(ws, cx))
            .collect();
        crate::jira::store(cx).update(cx, |s, cx| s.set_watched(keys, cx));
    }

    /// Parse a user-entered Jira ticket key or URL (`PAY-1423` or `https://.../browse/PAY-1423`).
    pub(crate) fn parse_jira_input(raw: &str, cx: &App) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if is_jira_key(trimmed) {
            return Some(trimmed.to_string());
        }
        let upper = trimmed.to_ascii_uppercase();
        if is_jira_key(&upper) {
            return Some(upper);
        }
        let host = crate::jira::configured_host(cx);
        crate::task_launcher::jira_key_in(trimmed, host.as_deref())
    }
}

pub(crate) fn remote_url_to_web_origin(remote: &str) -> Option<String> {
    let url = remote.trim();
    if url.is_empty() {
        return None;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let (auth_host, _) = rest.split_once('/')?;
        let host_port = auth_host.rsplit('@').next()?;
        if host_port.is_empty() {
            return None;
        }
        let web_scheme = if scheme.eq_ignore_ascii_case("http") {
            "http"
        } else {
            "https"
        };
        let clean_host = if scheme.eq_ignore_ascii_case("ssh") {
            host_port.split(':').next()?
        } else {
            host_port
        };
        return (!clean_host.is_empty()).then(|| format!("{web_scheme}://{clean_host}"));
    }
    if let Some((auth_host, _)) = url.split_once(':') {
        let host = auth_host.rsplit('@').next()?;
        return (!host.is_empty()).then(|| format!("https://{host}"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::remote_url_to_web_origin;

    #[test]
    fn converts_git_remotes_to_web_origins() {
        assert_eq!(
            remote_url_to_web_origin("http://bob:tok@localhost:8929/alice/review-fixtures.git")
                .as_deref(),
            Some("http://localhost:8929")
        );
        assert_eq!(
            remote_url_to_web_origin("https://gitlab.example.com/g/p.git").as_deref(),
            Some("https://gitlab.example.com")
        );
        assert_eq!(
            remote_url_to_web_origin("git@gitlab.example.com:g/p.git").as_deref(),
            Some("https://gitlab.example.com")
        );
        assert_eq!(
            remote_url_to_web_origin("ssh://git@gitlab.example.com:2222/g/p.git").as_deref(),
            Some("https://gitlab.example.com")
        );
    }
}
