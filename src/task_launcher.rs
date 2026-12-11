//! "Start from Anything" task launcher (`⌥⌘N` / `Mode::NewTask`).
//!
//! Paste a Jira key (`PAY-1423`), a Jira or GitLab MR URL, or a plain task
//! description, pick a repository (or plain folder), choose how to start
//! (`Claude Tab`, `Claude Terminal`, or `Shell`), and AbroMux creates an
//! isolated workspace folder + git worktree, pins the ticket or opens the MR
//! tab, names the workspace, and starts the agent in one step.

use crate::{
    AbroMux, TerminalOpts, claude_chat, gitlab,
    settings::Settings,
    workspace::{Node, Pane, Surface, Workspace},
};
use abromux_core::{folder, links, paths::tilde};
use gpui::{prelude::*, *};
use gpui_component::{WindowExt as _, notification::Notification};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

/// A git repository discovered on this machine for quick worktree checkout.
#[derive(Clone, Debug)]
pub struct RepoItem {
    pub name: String,
    pub path: PathBuf,
    pub display: String,
    pub is_current: bool,
}

/// How the new task workspace starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentChoice {
    ClaudeTab,
    ClaudeTerminal,
    Shell,
}

impl AgentChoice {
    pub fn default_choice() -> Self {
        if abromux_platform::MACOS {
            Self::ClaudeTab
        } else {
            Self::ClaudeTerminal
        }
    }

    pub fn next(self) -> Self {
        match (self, abromux_platform::MACOS) {
            (Self::ClaudeTab, _) => Self::ClaudeTerminal,
            (Self::ClaudeTerminal, _) => Self::Shell,
            (Self::Shell, true) => Self::ClaudeTab,
            (Self::Shell, false) => Self::ClaudeTerminal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeTab => "Claude Tab",
            Self::ClaudeTerminal => "Claude Terminal",
            Self::Shell => "Plain Shell",
        }
    }
}

/// What was recognized from what the user typed or pasted into Start Task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedTask {
    pub raw: String,
    /// Workspace display title (None if empty — auto-naming takes over).
    pub title: Option<String>,
    /// Safe folder & branch slug (e.g. `pay-1423-retry-webhooks`).
    pub slug: String,
    /// Jira ticket key or URL detected in input.
    pub jira: Option<String>,
    /// GitLab MR key (`group/project!12`) or URL detected in input.
    pub mr: Option<(gitlab::model::MrKey, Option<String>)>,
    /// Initial prompt to hand to the agent, if any.
    pub prompt: Option<String>,
    /// Hint word to promote a matching repo (e.g. project name from MR URL).
    pub repo_hint: Option<String>,
}

impl ParsedTask {
    /// One-line summary shown under the Start Task input box.
    pub fn summary(&self, agent: AgentChoice) -> String {
        let with = agent.label();
        if let Some((ref key, _)) = self.mr {
            format!(
                "GitLab {} · creates worktree, opens MR tab & starts {with}",
                key.reference()
            )
        } else if let Some(ref jira) = self.jira {
            format!("Jira {jira} · pins ticket, creates worktree & starts {with}")
        } else if self.title.is_some() {
            format!("New task · creates isolated workspace folder & starts {with}")
        } else {
            format!("Pick a repo below · creates isolated worktree & starts {with}")
        }
    }
}

/// Parse free-form text, a Jira key/URL, or a GitLab MR URL/reference.
pub fn parse_task_input(raw: &str, jira_base: Option<&str>) -> ParsedTask {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedTask {
            slug: fallback_slug(),
            ..Default::default()
        };
    }

    let mut jira: Option<String> = None;
    let mut mr: Option<(gitlab::model::MrKey, Option<String>)> = None;
    let mut repo_hint: Option<String> = None;

    // Scan whitespace-separated tokens for Jira keys/URLs and GitLab MRs.
    for tok in trimmed.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';'));
        if mr.is_none()
            && let Some(key) = gitlab::model::MrKey::parse(clean)
        {
            let url = clean
                .starts_with("http://")
                .then(|| clean.to_string())
                .or_else(|| clean.starts_with("https://").then(|| clean.to_string()));
            repo_hint = key.project.rsplit('/').next().map(String::from);
            mr = Some((key, url));
            continue;
        }
        if jira.is_none() {
            jira = jira_key_in(clean, jira_base);
        }
    }

    let title = if let Some((ref key, _)) = mr {
        let proj = key.project.rsplit('/').next().unwrap_or(&key.project);
        Some(format!("{proj} !{}", key.iid))
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        jira.clone().or_else(|| Some(short_title(trimmed)))
    } else {
        Some(short_title(trimmed))
    };

    let slug_src = title.as_deref().or(jira.as_deref()).unwrap_or("task");
    let slug = slugify(slug_src);

    let prompt = if let Some((ref key, _)) = mr {
        Some(format!(
            "Review merge request {} and help address any unresolved feedback or failing checks.",
            key.reference()
        ))
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        jira.as_ref()
            .map(|j| format!("Work on Jira ticket {j} ({trimmed})."))
            .or_else(|| Some(format!("Work on {trimmed}.")))
    } else {
        Some(trimmed.to_string())
    };

    ParsedTask {
        raw: trimmed.to_string(),
        title,
        slug,
        jira,
        mr,
        prompt,
        repo_hint,
    }
}

/// The Jira key `tok` names: a bare key (`PAY-1423`), or a Jira link's
/// (`…/browse/PAY-1423`, `…?selectedIssue=PAY-1423`) when `jira_base` is the
/// configured host or the link looks like Jira's.
pub(crate) fn jira_key_in(tok: &str, jira_base: Option<&str>) -> Option<String> {
    if links::is_jira_key(tok) {
        return Some(tok.to_string());
    }
    if !(tok.starts_with("http://") || tok.starts_with("https://")) {
        return None;
    }
    let ours = jira_base.is_some_and(|b| tok.starts_with(b.trim_end_matches('/')));
    if !ours && !tok.contains("atlassian.net") && !tok.contains("/browse/") {
        return None;
    }
    let key = tok
        .split_once("/browse/")
        .map(|(_, k)| k)
        .or_else(|| tok.split_once("selectedIssue=").map(|(_, k)| k))?;
    let key: String = key
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    links::is_jira_key(&key).then_some(key)
}

fn short_title(s: &str) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(60) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line,
    }
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { fallback_slug() } else { out }
}

fn fallback_slug() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() % 100_000);
    format!("task-{secs}")
}

/// Find git root containing `dir`, if any.
fn git_root_of(dir: &Path) -> Option<PathBuf> {
    let mut p = dir.to_path_buf();
    loop {
        if p.join(".git").exists() {
            return Some(p);
        }
        if !p.pop() {
            return None;
        }
    }
}

/// Discover git repositories in the standard roots (same as `workspace_folders.lua`),
/// placing the current workspace's repository first.
pub fn discover_repos(current_cwd: Option<&str>) -> Vec<RepoItem> {
    let mut out = vec![];
    let mut seen: HashSet<PathBuf> = HashSet::new();

    if let Some(cwd) = current_cwd
        && let Some(root) = git_root_of(Path::new(cwd))
        && let Ok(canon) = std::fs::canonicalize(&root)
        && seen.insert(canon)
    {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let display = tilde(&root.to_string_lossy());
        out.push(RepoItem {
            name,
            path: root,
            display,
            is_current: true,
        });
    }

    let home = crate::paths::home();
    let roots = ["repos", "src", "code", "projects", "dev", "Developer"];
    let mut found = vec![];
    for r in roots {
        let dir = home.join(r);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join(".git").exists() {
                continue;
            }
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(canon) {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let display = tilde(&path.to_string_lossy());
            found.push(RepoItem {
                name,
                path,
                display,
                is_current: false,
            });
        }
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.extend(found);
    out
}

/// The configured Jira's origin (`jira.host`), for ticket links.
pub(crate) fn jira_host(cx: &App) -> Option<String> {
    cx.global::<Settings>()
        .jira
        .host
        .as_deref()
        .and_then(links::origin)
}

struct PreparedTask {
    folder: PathBuf,
    work_cwd: PathBuf,
    warning: Option<String>,
}

/// Make the workspace folder and, for a repo, its worktree (off the main
/// thread), with the same code as ⇧⌘I and `abromux folder add`.
fn prepare_task_folder(
    root: PathBuf,
    name: String,
    agents_md: String,
    repo: Option<PathBuf>,
    branch: Option<String>,
) -> anyhow::Result<PreparedTask> {
    let dir = folder::create(&root, &name, &agents_md).map_err(anyhow::Error::msg)?;
    let mut work_cwd = dir.clone();
    let mut warning = None;
    if let Some(repo) = repo {
        match folder::add(&dir, &repo, branch.as_deref()) {
            Ok(c) => work_cwd = dir.join(c.path),
            Err(e) => warning = Some(format!("Worktree skipped: {e}")),
        }
    }
    Ok(PreparedTask {
        folder: dir,
        work_cwd,
        warning,
    })
}

impl AbroMux {
    /// Execute a confirmed `Mode::NewTask`: prepare the workspace folder +
    /// worktree off the main thread, then create the workspace, pin links/MR,
    /// and launch the chosen agent.
    pub(crate) fn launch_task(
        &mut self,
        parsed: ParsedTask,
        repo: Option<PathBuf>,
        agent: AgentChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = crate::folder::root(cx.global::<Settings>());
        let agents_md = crate::folder::agents_md();
        let display_name = parsed.title.clone().unwrap_or_else(|| parsed.slug.clone());
        // If this is a cached GitLab MR, check out its source branch directly!
        let mr_branch = parsed.mr.as_ref().and_then(|(k, _)| {
            gitlab::store(cx)
                .read(cx)
                .mrs
                .get(k)
                .and_then(|m| m.light.as_ref())
                .map(|l| l.source_branch.clone())
                .filter(|b| !b.is_empty())
        });
        let name_bg = display_name.clone();

        cx.spawn_in(window, async move |this, cx| {
            let prep = cx
                .background_spawn(async move {
                    prepare_task_folder(root, name_bg, agents_md, repo, mr_branch)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match prep {
                Ok(p) => {
                    this.finish_launch_task(parsed, display_name, p, agent, window, cx);
                }
                Err(e) => {
                    window.push_notification(
                        Notification::error(format!("{e:#}")).title("Couldn't start task"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn finish_launch_task(
        &mut self,
        parsed: ParsedTask,
        display_name: String,
        prep: PreparedTask,
        agent: AgentChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = prep.warning {
            window.push_notification(Notification::warning(w).title("Task workspace"), cx);
        }
        let mut env = BTreeMap::new();
        env.insert(
            "ABROMUX_WORKSPACE_DIR".into(),
            prep.folder.to_string_lossy().into_owned(),
        );
        env.insert("COMPOSE_PROJECT_NAME".into(), folder::tag(&prep.folder));

        self.next_ws += 1;
        let id = self.next_ws;
        self.building_home = Some(prep.folder.clone());
        self.building_env = env.clone();

        let cwd_str = prep.work_cwd.to_string_lossy().into_owned();
        let primary = match agent {
            AgentChoice::ClaudeTab if abromux_platform::MACOS => {
                let url = claude_chat::url_for(&prep.work_cwd, &claude_chat::Start::default());
                let s = self.make_browser(&url, window, cx);
                if let (Surface::Browser(b), Some(prompt)) = (&s, parsed.prompt.as_deref()) {
                    b.update(cx, |b, cx| b.chat_send(prompt, cx));
                }
                s
            }
            AgentChoice::ClaudeTerminal | AgentChoice::ClaudeTab => {
                let term = self.make_terminal(id, TerminalOpts::cwd(Some(cwd_str)), window, cx);
                if let Surface::Terminal(t) = &term {
                    let cmd = match parsed.prompt.as_deref() {
                        Some(p) => {
                            let escaped = p.replace('\'', "'\\''");
                            format!("claude '{escaped}'\r")
                        }
                        None => "claude\r".into(),
                    };
                    t.update(cx, |t, _| t.send(cmd.as_bytes()));
                }
                term
            }
            AgentChoice::Shell => {
                self.make_terminal(id, TerminalOpts::cwd(Some(cwd_str)), window, cx)
            }
        };

        self.building_home = None;
        self.building_env.clear();

        let pane = Pane {
            id: self.pane_id(),
            tabs: vec![primary],
            active: 0,
        };
        let focused = pane.id;
        let mut ws = Workspace::new(id, Some(display_name), Node::Leaf(pane), focused);
        ws.home = Some(prep.folder);
        ws.env = env;
        let (index, group) = self.new_workspace_slot(cx);
        ws.group = group;
        let index = self.insert_workspace(index, ws);
        if let Some(g) = self.groups.iter_mut().find(|g| Some(g.id) == group) {
            g.collapsed = false;
        }
        self.select_workspace(index, window, cx);

        // Open/pin detected GitLab MR or Jira ticket in a split beside the agent.
        if let Some((key, url)) = parsed.mr {
            if crate::plugins::opens_links("gitlab", cx) {
                if let Some(u) = url {
                    let _ = self.open_mr_ref(&u, window, cx);
                } else {
                    self.open_mr(key, window, cx);
                }
            } else {
                let web_url = url.or_else(|| {
                    let st = gitlab::store(cx).read(cx);
                    (!st.host.is_empty()).then(|| st.web_url(&key))
                });
                if let Some(u) = web_url
                    && !self.open_in_system_browser(&u, window, cx)
                {
                    let tab = self.make_browser(&u, window, cx);
                    self.add_tab(tab, window, cx);
                }
            }
        } else if let Some(jira) = parsed.jira {
            if let Some(host) = crate::task_launcher::jira_host(cx) {
                let url = format!("{host}/browse/{jira}");
                let tab = self.make_browser(&url, window, cx);
                self.add_tab(tab, window, cx);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::parse_task_input;

    #[test]
    fn parses_jira_key_and_prompt() {
        let p = parse_task_input("PAY-1423 fix webhook retries", None);
        assert_eq!(p.jira.as_deref(), Some("PAY-1423"));
        assert_eq!(p.title.as_deref(), Some("PAY-1423 fix webhook retries"));
        assert_eq!(p.slug, "pay-1423-fix-webhook-retries");
        assert!(p.prompt.as_deref().unwrap().contains("PAY-1423"));
    }

    #[test]
    fn parses_gitlab_mr_url() {
        let p = parse_task_input(
            "https://gitlab.example.com/acme/payments-api/-/merge_requests/42",
            None,
        );
        let (key, url) = p.mr.unwrap();
        assert_eq!(key.project, "acme/payments-api");
        assert_eq!(key.iid, 42);
        assert!(url.is_some());
        assert_eq!(p.repo_hint.as_deref(), Some("payments-api"));
        assert_eq!(p.title.as_deref(), Some("payments-api !42"));
    }

    #[test]
    fn parses_plain_task() {
        let p = parse_task_input("Refactor sidebar layout", None);
        assert!(p.jira.is_none());
        assert!(p.mr.is_none());
        assert_eq!(p.slug, "refactor-sidebar-layout");
        assert_eq!(p.title.as_deref(), Some("Refactor sidebar layout"));
    }
}
