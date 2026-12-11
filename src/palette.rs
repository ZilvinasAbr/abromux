//! The command palette (⌘⇧P) and the switcher (⌘P), as in cmux.
//!
//! ⌘P is one list searching every workspace and every workspace's tabs
//! (pinned ones first, hidden ones too, then its other tabs), each tab
//! tagged with its workspace, whose name it
//! matches too. Tab (or ⇧Tab) narrows it to this workspace's tabs, and
//! back; ↑ ↓ pick a row, Enter goes there.
//!
//! Commands are the app's actions with a title. Only the ones that apply to
//! what had focus when the palette opened are listed (terminal commands for
//! a terminal, browser ones for a browser), each with its shortcut. Choosing
//! one gives focus back and dispatches the action there, exactly as its
//! shortcut would.

use crate::{
    AbroMux, TITLEBAR_H, channel, keymap,
    paths::tilde,
    settings::{self, Command, Settings},
    shortcut_digit,
    theme::*,
    workspace::Surface,
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::path::Path;

actions!(
    palette,
    [SelectNext, SelectPrev, Confirm, ConfirmAlt, Dismiss, ToggleScope]
);

/// Key context of the palette, for its bindings in main.rs.
pub const CONTEXT: &str = "CommandPalette";
const WIDTH: f32 = 560.;
/// ⌘P's width, with room for each tab's workspace.
const SWITCHER_WIDTH: f32 = 720.;
const MAX_ROWS_HEIGHT: f32 = 360.;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Commands,
    Workspaces,
    /// A plugin's "Open … link": paste a link it opens. No rows; Enter
    /// opens it in a new tab.
    OpenLink(&'static str),
    /// ⇧⌘M: the cached GitLab merge requests. A pasted link or
    /// `group/project!12` that isn't cached opens too.
    MergeRequests,
    /// A question a script asked (`ui.prompt`): a line of text, or a
    /// choice from its items.
    Prompt,
    /// ⌥⌘N: "Start from Anything" task launcher (Jira key, MR URL, or task name + repo).
    NewTask,
    /// ⇧⌘N: pick a repository to open a detached single-repo worktree from origin/main.
    NewWorktree,
}

/// The question `Mode::Prompt` shows, and where its answer goes.
pub(crate) struct Prompt {
    pub id: u64,
    pub title: String,
    /// A list to choose from, not a line of text.
    pub pick: bool,
    /// Pick: typed text that matches no item answers too.
    pub allow_other: bool,
    /// What Enter does, said under the field.
    pub confirm: Option<String>,
    /// Dropped unanswered (Esc, a click outside, another palette), the
    /// asker hears it was cancelled.
    pub answer: Option<futures::channel::oneshot::Sender<serde_json::Value>>,
}

/// What ⌘P searches.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    /// Every workspace and every workspace's tabs.
    All,
    /// The tabs of the workspace you're on.
    Here,
}

/// One item of a pick: id, title, subtitle, detail.
pub(crate) type PromptItem = (String, String, Option<String>, Option<String>);

enum Target {
    Action(Box<dyn Action>),
    Workspace(usize),
    /// A tab, hidden or not, in any workspace.
    Tab(EntityId),
    Mr(crate::gitlab::model::MrKey),
    /// A prompt's item, by id.
    Choice(String),
    /// A repository for `Mode::NewTask` (None = plain workspace folder).
    Repo(Option<std::path::PathBuf>),
    /// A repository for `Mode::NewWorktree` (None = browse for a folder).
    WorktreeRepo(Option<std::path::PathBuf>),
}

struct Entry {
    title: SharedString,
    subtitle: Option<SharedString>,
    /// More words it matches, after the title.
    keywords: Vec<String>,
    keys: Option<SharedString>,
    target: Target,
    /// Drawn left of the title: an icon's name, and its colour if not the
    /// text's.
    icon: Option<(&'static str, Option<u32>)>,
    /// The workspace or tab you're on now.
    current: bool,
    /// ⌘P: a tab of the workspace you're on, so listed
    /// when narrowed to it.
    here: bool,
    /// ⌘P: the name of the tab's workspace, shown beside it in the full list.
    workspace: Option<SharedString>,
}

pub struct Palette {
    pub mode: Mode,
    input: Entity<InputState>,
    entries: Vec<Entry>,
    /// Indexes into `entries` that match the query, best first, with the
    /// matched character positions of each title.
    matches: Vec<(usize, Vec<usize>)>,
    selected: usize,
    /// Where focus goes back to, and where commands are dispatched.
    prev_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
    /// Workspaces (⌘P): what the list searches (Tab switches).
    scope: Option<Scope>,
    /// Prompt: the question.
    pub(crate) prompt: Option<Prompt>,
    /// NewTask: selected agent to start with (`Tab` cycles).
    task_agent: crate::task_launcher::AgentChoice,
    /// What `filter` last matched against.
    query: String,
}

/// A palette command: its title, subtitle, extra search words and action.
type Cmd = (String, Option<String>, Vec<String>, Box<dyn Action>);

/// Commands in palette order: the actions with a title, then the config
/// file's commands, then those of the project file at `project` (which
/// replace config ones of the same title). Ws1–9 and Tab1–9 have none: the
/// switcher and the tab bar cover them.
fn commands(project: Option<&Path>, cx: &App) -> Vec<Cmd> {
    // GitLab turned off (`gitlab.enabled`): none of its commands.
    let gitlab = crate::plugins::enabled("gitlab", cx);
    let builtin = keymap::ACTIONS
        .iter()
        .filter(|a| gitlab || !matches!(a.name, "goToMergeRequest" | "refreshMergeRequests"))
        .filter_map(|a| a.title.map(|t| (t.to_string(), None, vec![], (a.action)())));
    let plugins = crate::plugins::all()
        .iter()
        .filter(|p| crate::plugins::enabled(p.id, cx))
        .flat_map(|p| -> Vec<Cmd> {
            let action = Box::new(keymap::OpenPlugin { id: p.id.into() });
            let mut cmds: Vec<Cmd> = vec![(p.title.into(), None, vec![p.id.into()], action)];
            if let Some(title) = p.open_link {
                let action = Box::new(keymap::OpenPluginLink { id: p.id.into() });
                cmds.push((
                    title.into(),
                    None,
                    vec![p.id.into(), "url".into(), "link".into(), "paste".into()],
                    action,
                ));
            }
            cmds
        });
    // Each server of Settings › Servers: a workspace or a tab there.
    let servers = crate::servers::load()
        .into_iter()
        .flat_map(|s| -> Vec<Cmd> {
            let words = || {
                vec![
                    "server".into(),
                    "remote".into(),
                    "ssh".into(),
                    s.address.clone(),
                ]
            };
            let on = |tab| -> Box<dyn Action> {
                Box::new(keymap::OnServer {
                    address: s.address.clone(),
                    tab,
                })
            };
            vec![
                (
                    format!("Open Workspaces from {}", s.name),
                    Some("its workspaces that aren't open here".into()),
                    words(),
                    Box::new(keymap::OpenFromServer {
                        address: s.address.clone(),
                    }),
                ),
                (
                    format!("New Workspace on {}", s.name),
                    Some(s.address.clone()),
                    words(),
                    on(false),
                ),
                (
                    format!("New Tab on {}", s.name),
                    Some(s.address.clone()),
                    words(),
                    on(true),
                ),
            ]
        });
    // Dev servers that started on a host: forward them.
    let offers = crate::forward::offers()
        .into_iter()
        .map(|(host, port)| -> Cmd {
            (
                format!("Forward Port {port} of {}", crate::servers::label(&host)),
                Some(format!("127.0.0.1 here reaches {port} on {host}")),
                vec!["forward".into(), "port".into(), port.to_string()],
                Box::new(keymap::ForwardOffer {
                    address: host.clone(),
                    port,
                }),
            )
        });
    let builtin = builtin.chain(plugins).chain(servers).chain(offers);
    // A project file that doesn't parse shows its error as a command.
    let local = project.map(|p| (p, settings::read_project(p)));
    let local_titles: Vec<String> = match &local {
        Some((_, Ok(cmds))) => cmds.iter().map(|(c, _)| c.title.clone()).collect(),
        _ => vec![],
    };
    let entry = |c: &Command, project: Option<&Path>, index| -> Cmd {
        let action: Box<dyn Action> = Box::new(keymap::RunCommand {
            index,
            project: project.map(Path::to_path_buf),
        });
        let subtitle = c.description.clone().or_else(|| {
            let root = settings::project_root(project?);
            let name = root.file_name().unwrap_or(root.as_os_str());
            Some(format!("{} project", name.to_string_lossy()))
        });
        (c.title.clone(), subtitle, c.keywords.clone(), action)
    };
    let global: Vec<Cmd> = cx
        .global::<Settings>()
        .commands
        .iter()
        .enumerate()
        .filter(|(_, c)| !local_titles.contains(&c.title))
        .map(|(i, c)| entry(c, None, i))
        .collect();
    let local: Vec<Cmd> = match &local {
        Some((p, Ok(cmds))) => cmds
            .iter()
            .enumerate()
            .map(|(i, (c, _))| entry(c, Some(p), i))
            .collect(),
        Some((_, Err(e))) => vec![(
            "Project commands not loaded".into(),
            Some(e.clone()),
            vec![],
            Box::new(crate::ReloadConfig),
        )],
        None => vec![],
    };
    builtin.chain(global).chain(local).collect()
}

/// Every cached merge request, recently opened and yours first.
fn mr_entries(cx: &App) -> Vec<Entry> {
    let st = crate::gitlab::store(cx).read(cx);
    let mut mrs: Vec<_> = st.mrs.values().collect();
    mrs.sort_by(|a, b| {
        (b.inspected_at, b.roles.any(), &b.key).cmp(&(a.inspected_at, a.roles.any(), &a.key))
    });
    mrs.into_iter()
        .map(|m| {
            let l = m.light.as_ref();
            let title = l
                .map(|l| l.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| m.key.reference());
            let mut sub = vec![m.key.reference()];
            if let Some(l) = l {
                sub.push(l.source_branch.clone());
                if !l.author.is_empty() {
                    sub.push(l.author.clone());
                }
            }
            Entry {
                title: title.into(),
                keywords: sub.clone(),
                subtitle: Some(sub.join(" · ").into()),
                keys: None,
                target: Target::Mr(m.key.clone()),
                // GitLab orange.
                icon: Some(("gitlab", Some(0xfc6d26))),
                current: false,
                here: false,
                workspace: None,
            }
        })
        .collect()
}

impl AbroMux {
    /// ⌘⇧P / ⌘P: open the palette in `mode`, switch an open one to it, or
    /// close it if it's already showing `mode`.
    pub(crate) fn toggle_palette(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_focus = match self.palette.take() {
            Some(p) if p.mode == mode => {
                self.restore_focus(p.prev_focus, window, cx);
                return cx.notify();
            }
            // Switching modes: focus goes back first, so commands are
            // worked out for the pane rather than the palette's input.
            Some(p) => {
                if let Some(f) = &p.prev_focus {
                    window.focus(f);
                }
                p.prev_focus
            }
            None => window.focused(cx),
        };
        let entries = match mode {
            Mode::Commands => self.command_entries(window, cx),
            Mode::Workspaces => self.switcher_entries(cx),
            Mode::OpenLink(_) | Mode::Prompt => vec![],
            Mode::MergeRequests => mr_entries(cx),
            Mode::NewTask => self.task_repo_entries(cx),
            Mode::NewWorktree => self.worktree_repo_entries(cx),
        };
        let placeholder = match mode {
            Mode::Commands => "Type a command".to_string(),
            Mode::Workspaces => "Search workspaces and tabs".to_string(),
            Mode::OpenLink(_) => "Paste a link".to_string(),
            Mode::MergeRequests => "Search merge requests, or paste a link".to_string(),
            Mode::Prompt => String::new(),
            Mode::NewTask => {
                "Paste Jira key (PAY-1423), GitLab MR link, or task description…".to_string()
            }
            Mode::NewWorktree => "Choose a repository for a new worktree…".to_string(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        // A link of that kind on the clipboard is there to start with,
        // selected: Enter opens it, a paste replaces it.
        let clipboard_link = match mode {
            Mode::OpenLink(id) => cx
                .read_from_clipboard()
                .and_then(|c| c.text())
                .map(|t| t.trim().to_string())
                .filter(|t| crate::plugins::find(id).is_some_and(|p| (p.claims)(t))),
            Mode::NewTask => cx
                .read_from_clipboard()
                .and_then(|c| c.text())
                .map(|t| t.trim().to_string())
                .filter(|t| {
                    !t.contains('\n')
                        && (crate::gitlab::model::MrKey::parse(t).is_some()
                            || crate::task_launcher::parse_task_input(t, None)
                                .jira
                                .is_some())
                }),
            _ => None,
        };
        if let Some(link) = &clipboard_link {
            input.update(cx, |i, cx| i.set_value(link.clone(), window, cx));
        }
        cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change
                    if this
                        .palette
                        .as_ref()
                        .is_some_and(|p| matches!(p.mode, Mode::OpenLink(_))) =>
                {
                    // The line under the input follows what's typed.
                    cx.notify()
                }
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
                    if let Some(p) = &mut this.palette {
                        p.filter(&query);
                        cx.notify();
                    }
                }
                // Focus went somewhere else (a click outside, a pane taking it).
                InputEvent::Blur if this.palette.as_ref().is_some_and(|p| &p.input == input) => {
                    this.palette = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        abromux_platform::window::focus_gpui(window);
        if clipboard_link.is_some() {
            crate::focus_selected(&input, window, cx);
        } else {
            input.update(cx, |i, cx| i.focus(window, cx));
        }
        let mut palette = Palette {
            mode,
            input,
            entries,
            matches: vec![],
            selected: 0,
            prev_focus,
            scroll: ScrollHandle::new(),
            scope: (mode == Mode::Workspaces).then_some(Scope::All),
            prompt: None,
            task_agent: crate::task_launcher::AgentChoice::default_choice(),
            query: String::new(),
        };
        let initial_query = clipboard_link.as_deref().unwrap_or("");
        palette.filter(initial_query);
        self.palette = Some(palette);
        cx.notify();
    }

    /// Show a script's question in the palette, in place of whatever it
    /// showed. Returns the prompt's id, for `close_prompt`.
    pub(crate) fn open_prompt(
        &mut self,
        mut prompt: Prompt,
        items: Vec<PromptItem>,
        placeholder: Option<String>,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        prompt.id = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = prompt.id;
        if self
            .palette
            .as_ref()
            .is_some_and(|p| p.mode == Mode::Prompt)
        {
            // Toggling would only close it.
            self.palette = None;
        }
        self.toggle_palette(Mode::Prompt, window, cx);
        let Some(p) = &mut self.palette else {
            return id;
        };
        p.entries = items
            .into_iter()
            .map(|(id, title, subtitle, detail)| Entry {
                title: title.into(),
                subtitle: subtitle.map(Into::into),
                keywords: vec![id.clone()],
                keys: detail.map(Into::into),
                target: Target::Choice(id),
                icon: None,
                current: false,
                here: false,
                workspace: None,
            })
            .collect();
        let input = p.input.clone();
        // The title shows above the field, so the hint doesn't repeat it.
        let hint = placeholder.unwrap_or_else(|| {
            if prompt.pick {
                "Type to filter".into()
            } else {
                String::new()
            }
        });
        input.update(cx, |i, cx| {
            i.set_placeholder(hint, window, cx);
            if let Some(v) = &value {
                i.set_value(v.clone(), window, cx);
            }
        });
        p.prompt = Some(prompt);
        let typed = input.read(cx).value().to_string();
        p.filter(&typed);
        cx.notify();
        id
    }

    /// Close prompt `id` if it's still showing (its time ran out, or the
    /// script went away); the asker hears it was cancelled.
    pub(crate) fn close_prompt(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .palette
            .as_ref()
            .and_then(|p| p.prompt.as_ref())
            .is_some_and(|q| q.id == id)
        {
            self.close_palette(window, cx);
        }
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.take() {
            self.restore_focus(p.prev_focus, window, cx);
            cx.notify();
        }
    }

    fn restore_focus(
        &mut self,
        prev: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match prev {
            Some(f) => window.focus(&f),
            None => self.focus_active(window, cx),
        }
    }

    fn confirm_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut p) = self.palette.take() else {
            return;
        };
        // Typed in the same moment as Enter: its filtering hasn't run yet.
        let typed = p.input.read(cx).value().to_string();
        if p.query != typed {
            p.filter(&typed);
        }
        if p.mode == Mode::Prompt {
            let chosen = p
                .matches
                .get(p.selected)
                .map(|&(ix, _)| &p.entries[ix].target);
            let answer = match (&p.prompt, chosen) {
                (Some(q), _) if !q.pick => Some(serde_json::json!(typed)),
                (Some(_), Some(Target::Choice(id))) => Some(serde_json::json!(id)),
                (Some(q), None) if q.allow_other && !typed.trim().is_empty() => {
                    Some(serde_json::json!({ "text": typed }))
                }
                _ => None,
            };
            let Some(answer) = answer else {
                // Nothing to answer with yet: it stays.
                self.palette = Some(p);
                return;
            };
            if let Some(tx) = p.prompt.as_mut().and_then(|q| q.answer.take()) {
                let _ = tx.send(serde_json::json!({ "answer": answer }));
            }
            self.restore_focus(p.prev_focus, window, cx);
            return cx.notify();
        }
        if p.mode == Mode::NewTask {
            let parsed = crate::task_launcher::parse_task_input(
                &typed,
                crate::task_launcher::jira_host(cx).as_deref(),
            );
            let repo = p
                .matches
                .get(p.selected)
                .and_then(|&(ix, _)| match &p.entries[ix].target {
                    Target::Repo(r) => Some(r.clone()),
                    _ => None,
                })
                .flatten();
            let agent = p.task_agent;
            cx.notify();
            self.launch_task(parsed, repo, agent, window, cx);
            return;
        }
        if let Mode::OpenLink(id) = p.mode {
            let url = p.input.read(cx).value().trim().to_string();
            // Not one it opens: the palette stays, saying so.
            if !crate::plugins::find(id).is_some_and(|pl| (pl.claims)(&url)) {
                self.palette = Some(p);
                return cx.notify();
            }
            self.restore_focus(p.prev_focus, window, cx);
            return self.open_plugin_link(id, &url, window, cx);
        }
        let Some(&(ix, _)) = p.matches.get(p.selected) else {
            let typed = p.input.read(cx).value().to_string();
            if p.mode == Mode::MergeRequests && crate::gitlab::model::MrKey::parse(&typed).is_some()
            {
                cx.notify();
                return {
                    if let Err(e) = self.open_mr_ref(&typed, window, cx) {
                        gpui_component::WindowExt::push_notification(
                            window,
                            gpui_component::notification::Notification::error(format!("{e:#}")),
                            cx,
                        );
                    }
                };
            }
            self.palette = Some(p);
            return;
        };
        let entry = p.entries.swap_remove(ix);
        cx.notify();
        match entry.target {
            Target::Action(action) => {
                // Dispatched where focus was, so terminal and browser
                // commands reach their view.
                self.restore_focus(p.prev_focus, window, cx);
                window.dispatch_action(action, cx);
            }
            Target::Workspace(id) => match self.workspaces.iter().position(|w| w.id == id) {
                Some(i) => self.select_workspace(i, window, cx),
                None => self.restore_focus(p.prev_focus, window, cx),
            },
            Target::Mr(k) => self.open_mr(k, window, cx),
            Target::WorktreeRepo(Some(repo)) => {
                self.restore_focus(p.prev_focus, window, cx);
                self.launch_worktree_workspace(repo, window, cx);
            }
            Target::WorktreeRepo(None) => {
                self.restore_focus(p.prev_focus, window, cx);
                self.choose_repo_and_launch_worktree(window, cx);
            }
            // Answered above.
            Target::Choice(_) | Target::Repo(_) => {}
            Target::Tab(id) => {
                if self.pin_workspace(id).is_some() {
                    self.reveal_tab(id, window, cx);
                } else {
                    self.restore_focus(p.prev_focus, window, cx);
                }
            }
        }
    }

    /// Workspace `wi`'s tabs as ⌘P rows.
    fn tab_entries(&self, wi: usize, cx: &App) -> Vec<Entry> {
        let ws = &self.workspaces[wi];
        let focused = ws.focused_surface().map(|s| s.entity_id());
        let items = ws.pinned_surfaces();
        let detail = |s: &Surface| -> Option<String> {
            match s {
                Surface::Browser(b) => Some(b.read(cx).url.clone()),
                Surface::Terminal(_) => s.cwd(cx).map(|c| tilde(&c)),
                Surface::Plugin(_) => None,
            }
        };
        let subtitle = |parts: Vec<String>| -> Option<SharedString> {
            let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
            (!parts.is_empty()).then(|| parts.join("  ·  ").into())
        };
        let entry = |s: &Surface, subtitle: Option<SharedString>, keys| Entry {
            title: s.title(cx).into(),
            subtitle,
            keywords: vec![],
            keys,
            target: Target::Tab(s.entity_id()),
            icon: Some((s.icon(cx), None)),
            current: Some(s.entity_id()) == focused,
            here: false,
            workspace: None,
        };
        let mut out = vec![];
        let mut listed = vec![];
        for (i, (s, hidden)) in items.iter().enumerate() {
            let keys = (i < crate::pins::DIGITS)
                .then(|| crate::keymap::default_label(&format!("link{}", i + 1)).into());
            listed.push(s.entity_id());
            let state = if *hidden { "pinned, hidden" } else { "pinned" };
            out.push(entry(
                s,
                subtitle(vec![state.into(), detail(s).unwrap_or_default()]),
                keys,
            ));
        }
        // Pinned ones come first; the rest follow in layout order.
        let rest: Vec<Entry> = ws
            .surfaces()
            .filter(|s| !listed.contains(&s.entity_id()))
            .map(|s| entry(s, subtitle(vec![detail(s).unwrap_or_default()]), None))
            .collect();
        out.extend(rest);
        out
    }

    /// The commands that apply to what has focus now, with their shortcuts.
    fn command_entries(&self, window: &Window, cx: &mut App) -> Vec<Entry> {
        let browser = matches!(self.ws().focused_surface(), Some(Surface::Browser(_)));
        let project = self
            .focused_cwd(cx)
            .and_then(|d| settings::find_project(Path::new(&d)));
        let available: Vec<_> = commands(project.as_deref(), cx)
            .into_iter()
            // Root actions are always available; this drops terminal ones
            // when a browser has focus and the other way round.
            .filter(|(.., a)| window.is_action_available(a.as_ref(), cx))
            // Its handler sits on the root, but it only acts on a browser.
            .filter(|(.., a)| browser || !a.as_any().is::<crate::FocusAddressBar>())
            .collect();
        let stack = window.context_stack();
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        available
            .into_iter()
            .map(|(title, subtitle, keywords, action)| {
                let title = match title.as_str() {
                    "Quit" => format!("Quit {}", channel::app_name()),
                    "About" => format!("About {}", channel::app_name()),
                    _ => title,
                };
                // The first binding whose context applies is the main one
                // (⌘⇧] before ⌃⇥). gpui's own lookup would hide ⌥⌘I behind
                // gpui-component's context-free inspector binding, which
                // never runs.
                let keys = keymap
                    .bindings_for_action(action.as_ref())
                    .find(|b| b.predicate().is_none_or(|p| p.depth_of(&stack).is_some()))
                    .map(|b| {
                        b.keystrokes()
                            .iter()
                            .map(|k| key_label(k.modifiers(), k.key()))
                            .collect::<Vec<_>>()
                            .join(" ")
                            .into()
                    });
                Entry {
                    title: title.into(),
                    subtitle: subtitle.map(Into::into),
                    keywords,
                    keys,
                    target: Target::Action(action),
                    icon: None,
                    current: false,
                    here: false,
                    workspace: None,
                }
            })
            .collect()
    }

    fn workspace_entries(&self, cx: &App) -> Vec<Entry> {
        let n = self.workspaces.len();
        self.workspaces
            .iter()
            .enumerate()
            .map(|(i, ws)| {
                // A workspace on another machine says which, and is found
                // by its server's name too.
                let server = ws.host.as_deref().map(crate::servers::label);
                let cwd = ws.cwd(cx).map(|c| tilde(&c));
                let subtitle = match (&server, cwd) {
                    (Some(s), Some(c)) => Some(format!("on {s} · {c}")),
                    (Some(s), None) => Some(format!("on {s}")),
                    (None, c) => c,
                };
                Entry {
                    keywords: server.into_iter().chain(ws.host.clone()).collect(),
                    title: ws.name(cx).into(),
                    subtitle: subtitle.map(Into::into),
                    keys: shortcut_digit(i, n)
                        .map(|d| crate::keymap::default_label(&format!("workspace{d}")).into()),
                    target: Target::Workspace(ws.id),
                    icon: Some((if ws.host.is_some() { "globe" } else { "folder" }, None)),
                    current: i == self.active,
                    here: false,
                    workspace: None,
                }
            })
            .collect()
    }

    /// ⌘P's rows: every workspace, then the tabs of the one you're on, then
    /// those of the others in sidebar order. A tab matches its workspace's
    /// name too (below a match on its own title).
    fn switcher_entries(&self, cx: &App) -> Vec<Entry> {
        let mut out = self.workspace_entries(cx);
        let others = (0..self.workspaces.len()).filter(|&wi| wi != self.active);
        for wi in std::iter::once(self.active).chain(others) {
            let here = wi == self.active;
            let name = self.workspaces[wi].name(cx);
            out.extend(self.tab_entries(wi, cx).into_iter().map(|mut e| {
                e.here = here;
                if !here {
                    // ⌥⌘1…9 and the dot are this workspace's.
                    e.keys = None;
                    e.current = false;
                }
                e.keywords.push(name.clone());
                e.workspace = Some(name.clone().into());
                e
            }));
        }
        out
    }

    /// Handlers for the palette's keys, put on the root element.
    pub(crate) fn palette_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_selection(-1, cx)))
            .on_action(
                cx.listener(|this, _: &Confirm, window, cx| this.confirm_palette(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ConfirmAlt, window, cx| this.confirm_palette_alt(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close_palette(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleScope, _, cx| this.toggle_scope(cx)))
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(p) = &mut self.palette else { return };
        let n = p.matches.len() as isize;
        if n == 0 {
            return;
        }
        p.selected = (p.selected as isize + by).rem_euclid(n) as usize;
        p.scroll.scroll_to_item(p.selected);
        cx.notify();
    }

    fn confirm_palette_alt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut p) = self.palette.take() else {
            return;
        };
        if p.mode != Mode::NewWorktree {
            self.palette = Some(p);
            self.confirm_palette(window, cx);
            return;
        }
        let typed = p.input.read(cx).value().to_string();
        if p.query != typed {
            p.filter(&typed);
        }
        let Some(&(ix, _)) = p.matches.get(p.selected) else {
            self.palette = Some(p);
            return;
        };
        let entry = p.entries.swap_remove(ix);
        cx.notify();
        match entry.target {
            Target::WorktreeRepo(Some(repo)) => {
                self.restore_focus(p.prev_focus, window, cx);
                self.open_main_repo_workspace(repo, window, cx);
            }
            Target::WorktreeRepo(None) => {
                self.restore_focus(p.prev_focus, window, cx);
                self.choose_repo_and_launch_worktree(window, cx);
            }
            _ => self.restore_focus(p.prev_focus, window, cx),
        }
    }

    fn choose_repo_and_launch_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose Repository Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(root) = abromux_core::worktree::main_repo_root(&dir) {
                    this.launch_worktree_workspace(root, window, cx);
                } else {
                    gpui_component::WindowExt::push_notification(
                        window,
                        gpui_component::notification::Notification::warning(format!(
                            "{} is not inside a git repository",
                            tilde(&dir.to_string_lossy())
                        )),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn worktree_repo_entries(&self, cx: &App) -> Vec<Entry> {
        let cwd = self.focused_cwd(cx);
        let active_repos: Vec<String> = self
            .workspaces
            .iter()
            .filter_map(|ws| ws.worktree.as_ref().map(|w| w.repo_path.clone()))
            .collect();
        let repos = crate::worktree::discover_repos(cwd.as_deref(), &active_repos);
        let mut out: Vec<Entry> = repos
            .into_iter()
            .map(|r| {
                let mut parts = vec![tilde(&r.path.to_string_lossy())];
                if r.is_current {
                    parts.push("current".into());
                } else if r.is_recent {
                    parts.push("recent".into());
                }
                if r.active_worktrees > 0 {
                    parts.push(format!("{} active", r.active_worktrees));
                }
                Entry {
                    title: r.name.into(),
                    subtitle: Some(parts.join("  ·  ").into()),
                    keywords: vec![r.path.to_string_lossy().into_owned()],
                    keys: None,
                    target: Target::WorktreeRepo(Some(r.path)),
                    icon: Some(("git-branch", None)),
                    current: r.is_current,
                    here: false,
                    workspace: None,
                }
            })
            .collect();
        out.push(Entry {
            title: "+ Choose repository folder…".into(),
            subtitle: Some("Browse for any git repository on this Mac".into()),
            keywords: vec!["browse".into(), "folder".into(), "add".into(), "open".into()],
            keys: None,
            target: Target::WorktreeRepo(None),
            icon: Some(("folder", None)),
            current: false,
            here: false,
            workspace: None,
        });
        out
    }

    fn task_repo_entries(&self, cx: &App) -> Vec<Entry> {
        let cwd = self.focused_cwd(cx);
        let repos = crate::task_launcher::discover_repos(cwd.as_deref());
        let mut out: Vec<Entry> = repos
            .into_iter()
            .map(|r| Entry {
                title: r.name.clone().into(),
                subtitle: Some(if r.is_current {
                    format!("{} · current", r.display).into()
                } else {
                    r.display.into()
                }),
                keywords: vec![r.path.to_string_lossy().into_owned()],
                keys: None,
                target: Target::Repo(Some(r.path)),
                icon: Some(("git-branch", None)),
                current: r.is_current,
                here: false,
                workspace: None,
            })
            .collect();
        out.push(Entry {
            title: "Plain workspace folder (no repo)".into(),
            subtitle: Some("Create an empty scoped folder under ~/.abromux/ws/".into()),
            keywords: vec!["plain".into(), "empty".into(), "none".into()],
            keys: None,
            target: Target::Repo(None),
            icon: Some(("folder", None)),
            current: false,
            here: false,
            workspace: None,
        });
        out
    }

    /// Tab in ⌘P: search only this workspace's tabs, or everything again.
    /// Tab in ⌥⌘N (Start Task): cycle the agent to start with.
    fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.palette else { return };
        if p.mode == Mode::NewTask {
            p.task_agent = p.task_agent.next();
            cx.notify();
            return;
        }
        let Some(scope) = p.scope else { return };
        p.scope = Some(match scope {
            Scope::All => Scope::Here,
            Scope::Here => Scope::All,
        });
        let query = p.input.read(cx).value().to_string();
        p.filter(&query);
        cx.notify();
    }

    /// The list's rows. `show_workspace`: tag each tab with its workspace.
    fn palette_rows(
        entries: &[Entry],
        matches: &[(usize, Vec<usize>)],
        selected: usize,
        show_workspace: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        matches
            .iter()
            .enumerate()
            .map(|(row, (ix, positions))| {
                let e = &entries[*ix];
                let lit = row == selected;
                div()
                    .id(("palette-row", row))
                    .mx(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(lit, |d| d.bg(tint(0x1a)))
                    .when(!lit, |d| d.hover(|s| s.bg(rgba(pal().hover))))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(p) = &mut this.palette {
                            p.selected = row;
                        }
                        this.confirm_palette(window, cx);
                    }))
                    .children(e.icon.map(|(name, color)| {
                        icon(name)
                            .size(px(14.))
                            .text_color(color.map_or(rgb(pal().muted), rgb))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(260.))
                                    .truncate()
                                    .text_size(px(13.))
                                    .when(e.current, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(highlighted(&e.title, positions)),
                            )
                            .children(e.subtitle.clone().map(|s| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(rgb(pal().muted))
                                    .child(s)
                            })),
                    )
                    .children(e.workspace.clone().filter(|_| show_workspace).map(|w| {
                        div()
                            .flex_none()
                            .max_w(px(180.))
                            .truncate()
                            .px(px(6.))
                            .rounded(px(4.))
                            .bg(tint(0x0d))
                            .text_size(px(11.))
                            .text_color(rgb(pal().muted))
                            .child(w)
                    }))
                    .when(e.current, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(pal().accent)),
                        )
                    })
                    .children(e.keys.clone().map(|k| {
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(rgb(pal().muted))
                            .child(k)
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// A scrolling list of rows, under a heading if it has one.
    fn palette_column(
        id: &'static str,
        heading: Option<SharedString>,
        scroll: &ScrollHandle,
        rows: Vec<AnyElement>,
        empty: SharedString,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .children(heading.map(|h| {
                div()
                    .px(px(16.))
                    .pt(px(8.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(pal().muted))
                    .child(h)
            }))
            .child(
                div()
                    .id(id)
                    .max_h(px(MAX_ROWS_HEIGHT))
                    .py(px(6.))
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px(px(16.))
                                .py(px(8.))
                                .text_size(px(12.5))
                                .text_color(rgb(pal().muted))
                                .child(empty),
                        )
                    })
                    .children(rows),
            )
    }

    pub(crate) fn render_palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let rows = Self::palette_rows(
            &p.entries,
            &p.matches,
            p.selected,
            p.scope == Some(Scope::All),
            cx,
        );
        let heading: Option<SharedString> = match p.mode {
            Mode::NewTask => {
                let typed = p.input.read(cx).value().to_string();
                let parsed = crate::task_launcher::parse_task_input(
                    &typed,
                    crate::task_launcher::jira_host(cx).as_deref(),
                );
                Some(parsed.summary(p.task_agent).into())
            }
            _ => p.scope.map(|s| match s {
                Scope::All => "All workspaces and tabs".into(),
                Scope::Here => format!("Tabs in {}", self.ws().name(cx)).into(),
            }),
        };
        let empty: SharedString = match p.mode {
            Mode::NewTask => "Press Enter to start a plain workspace folder.".into(),
            Mode::NewWorktree => "No repositories match your search.".into(),
            Mode::Commands => "No commands match your search.".into(),
            Mode::Workspaces => match p.scope {
                Some(Scope::Here) => "No tabs here match your search.".into(),
                _ => "No workspaces or tabs match your search.".into(),
            },
            Mode::Prompt => {
                let typed = p.input.read(cx).value().to_string();
                let q = p.prompt.as_ref();
                let confirm = q.and_then(|q| q.confirm.clone());
                match q {
                    Some(q) if !q.pick => {
                        let what = confirm.unwrap_or_else(|| format!("Use “{}”", typed.trim()));
                        format!("↵ {what}  ·  esc cancel").into()
                    }
                    Some(q) if q.allow_other && !typed.trim().is_empty() => {
                        format!("↵ Use “{}”  ·  esc cancel", typed.trim()).into()
                    }
                    _ => "Nothing matches.  ·  esc cancel".into(),
                }
            }
            Mode::MergeRequests => {
                if crate::gitlab::model::MrKey::parse(&p.input.read(cx).value()).is_some() {
                    "Enter to open this merge request".into()
                } else {
                    "No cached merge requests match. Paste a link to open any.".into()
                }
            }
            Mode::OpenLink(id) => {
                let url = p.input.read(cx).value().trim().to_string();
                let plugin = crate::plugins::find(id);
                let what = plugin
                    .and_then(|pl| pl.open_link)
                    .unwrap_or("Open link")
                    .trim_end_matches('…');
                match plugin {
                    _ if url.is_empty() => {
                        format!("{what}: paste its link  ·  Esc to cancel").into()
                    }
                    Some(pl) if (pl.claims)(&url) => {
                        "Enter to open it in a new tab  ·  Esc to cancel".into()
                    }
                    _ => format!("Not a link this opens ({what})  ·  Esc to cancel").into(),
                }
            }
        };
        Some(
            div()
                .absolute()
                .inset_0()
                // Clicking outside closes it.
                .child(
                    div()
                        .id("palette-backdrop")
                        .absolute()
                        .inset_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(TITLEBAR_H + 8.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("palette")
                                .key_context(CONTEXT)
                                .w(px(if p.scope.is_some() { SWITCHER_WIDTH } else { WIDTH }))
                                .max_w(relative(0.94))
                                .flex()
                                .flex_col()
                                .rounded(px(10.))
                                .bg(rgb(pal().tabbar_bg))
                                .border_1()
                                .border_color(rgb(pal().border))
                                .shadow_lg()
                                .overflow_hidden()
                                .occlude()
                                // Keep focus in the input when a row is clicked.
                                .on_mouse_down(MouseButton::Left, |_, window, _| {
                                    window.prevent_default()
                                })
                                .when_some(p.prompt.as_ref().map(|q| q.title.clone()), |d, t| {
                                    d.child(
                                        div()
                                            .px(px(14.))
                                            .pt(px(9.))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(pal().muted))
                                            .child(t),
                                    )
                                })
                                .child(
                                    div()
                                        .h(px(40.))
                                        .px(px(14.))
                                        .flex()
                                        .items_center()
                                        .border_b_1()
                                        .border_color(rgb(pal().border))
                                        .child(
                                            Input::new(&p.input)
                                                .appearance(false)
                                                .text_size(px(14.))
                                                .h_full()
                                                .px_0()
                                                .py_0(),
                                        ),
                                )
                                .child(Self::palette_column(
                                    "palette-rows",
                                    heading,
                                    &p.scroll,
                                    rows,
                                    empty,
                                ))
                                .when_some(
                                    p.prompt
                                        .as_ref()
                                        .filter(|q| q.pick && !p.matches.is_empty())
                                        .map(|q| q.confirm.clone().unwrap_or("choose".into())),
                                    |d, confirm| {
                                        d.child(
                                            div()
                                                .px(px(14.))
                                                .py(px(6.))
                                                .border_t_1()
                                                .border_color(rgb(pal().border))
                                                .text_size(px(11.))
                                                .text_color(rgb(pal().muted))
                                                .child(format!(
                                                    "↑↓ select  ·  ↵ {confirm}  ·  esc cancel"
                                                )),
                                        )
                                    },
                                )
                                .when(p.mode == Mode::NewTask, |d| {
                                    let agent = p.task_agent.label();
                                    d.child(
                                        div()
                                            .px(px(14.))
                                            .py(px(6.))
                                            .border_t_1()
                                            .border_color(rgb(pal().border))
                                            .text_size(px(11.))
                                            .text_color(rgb(pal().muted))
                                            .child(format!(
                                                "⇥ Agent: {agent}  ·  ↑↓ pick repo  ·  ↵ start task  ·  esc cancel"
                                            )),
                                    )
                                })
                                .when(p.mode == Mode::NewWorktree, |d| {
                                    d.child(
                                        div()
                                            .px(px(14.))
                                            .py(px(6.))
                                            .border_t_1()
                                            .border_color(rgb(pal().border))
                                            .text_size(px(11.))
                                            .text_color(rgb(pal().muted))
                                            .child(
                                                "↵ Worktree from origin/main  ·  ⌥↵ Open main repo  ·  esc cancel",
                                            ),
                                    )
                                })
                                .children(p.scope.map(|scope| {
                                    div()
                                        .px(px(14.))
                                        .py(px(6.))
                                        .border_t_1()
                                        .border_color(rgb(pal().border))
                                        .text_size(px(11.))
                                        .text_color(rgb(pal().muted))
                                        .child(match scope {
                                            Scope::All => {
                                                "⇥ only this workspace  ·  ↑↓ select  ·  ↵ go  ·  esc close"
                                            }
                                            Scope::Here => {
                                                "⇥ all workspaces  ·  ↑↓ select  ·  ↵ go  ·  esc close"
                                            }
                                        })
                                }))
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Palette {
    fn filter(&mut self, query: &str) {
        self.query = query.to_string();
        if self.mode == Mode::NewTask {
            // Keep every repo visible, promoting any repo whose name matches
            // a token in the task text (or the MR project name) to the top.
            let parsed = crate::task_launcher::parse_task_input(query, None);
            let words: Vec<String> = query
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .filter(|w| w.len() >= 2)
                .map(|w| w.to_ascii_lowercase())
                .collect();
            let hint = parsed.repo_hint.map(|h| h.to_ascii_lowercase());
            let mut scored: Vec<(i32, usize)> = self
                .entries
                .iter()
                .enumerate()
                .map(|(ix, e)| {
                    let name = e.title.to_ascii_lowercase();
                    let mut score = if e.current { 10 } else { 0 };
                    if matches!(e.target, Target::Repo(None)) {
                        score = -100;
                    }
                    if let Some(ref h) = hint {
                        if name == *h {
                            score += 1000;
                        } else if name.contains(h.as_str()) {
                            score += 400;
                        }
                    }
                    for w in &words {
                        if name == *w {
                            score += 500;
                        } else if name.contains(w.as_str()) {
                            score += 200;
                        }
                    }
                    (score, ix)
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            self.matches = scored.into_iter().map(|(_, ix)| (ix, vec![])).collect();
            self.selected = 0;
            self.scroll.scroll_to_item(0);
            return;
        }
        let here = self.scope == Some(Scope::Here);
        self.matches = rank(&self.entries, query, |e| !here || e.here);
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }
}

/// `entries` that `keep` and that match `query`, best first, with the
/// matched character positions of each title.
fn rank(entries: &[Entry], query: &str, keep: impl Fn(&Entry) -> bool) -> Vec<(usize, Vec<usize>)> {
    {
        let mut scored: Vec<(i32, usize, Vec<usize>)> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| keep(e))
            .filter_map(|(i, e)| match fuzzy_match(query, &e.title) {
                Some((score, pos)) => Some((score, i, pos)),
                // A keyword match ranks below any title match.
                None => e
                    .keywords
                    .iter()
                    .filter_map(|k| fuzzy_match(query, k))
                    .map(|(score, _)| (score - 2000, i, vec![]))
                    .max_by_key(|(score, ..)| *score),
            })
            .collect();
        // Best score first; ties keep palette order.
        scored.sort_by_key(|(score, i, _)| (-score, *i));
        scored.into_iter().map(|(_, i, pos)| (i, pos)).collect()
    }
}

/// The title with matched characters in the accent colour.
fn highlighted(title: &SharedString, positions: &[usize]) -> StyledText {
    let style = HighlightStyle {
        color: Some(rgb(pal().accent_bright).into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let highlights = title
        .char_indices()
        .enumerate()
        .filter(|(ci, _)| positions.contains(ci))
        .map(|(_, (b, c))| (b..b + c.len_utf8(), style))
        .collect::<Vec<_>>();
    StyledText::new(title.clone()).with_highlights(highlights)
}

/// A shortcut as this OS shows it: `⇧⌘P` on macOS, `Ctrl+Shift+P` on Linux.
pub(crate) fn key_label(m: &Modifiers, key: &str) -> String {
    if abromux_platform::MACOS {
        mac_key_label(m, key)
    } else {
        linux_key_label(m, key)
    }
}

/// gpui folds shift into these keys (cmd-} is ⌘⇧]): whether shift is held,
/// and the key it was on.
fn unfold_shift<'a>(m: &Modifiers, key: &'a str) -> (bool, &'a str) {
    match key {
        "{" => (true, "["),
        "}" => (true, "]"),
        "<" => (true, ","),
        k => (m.shift, k),
    }
}

/// The way Linux apps write shortcuts: `Ctrl+Alt+Shift+Super+Key`.
fn linux_key_label(m: &Modifiers, key: &str) -> String {
    let (shift, key) = unfold_shift(m, key);
    let mut parts: Vec<String> = [
        (m.control, "Ctrl"),
        (m.alt, "Alt"),
        (shift, "Shift"),
        (m.platform, "Super"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_string())
    .collect();
    parts.push(match key {
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "escape" => "Esc".into(),
        "+" => "Plus".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    });
    parts.join("+")
}

/// A shortcut the way macOS menus show it: ⌃⌥⇧⌘ then the key.
fn mac_key_label(m: &Modifiers, key: &str) -> String {
    let (shift, key) = unfold_shift(m, key);
    let mut s = String::new();
    for (on, sym) in [
        (m.control, '⌃'),
        (m.alt, '⌥'),
        (shift, '⇧'),
        (m.platform, '⌘'),
    ] {
        if on {
            s.push(sym);
        }
    }
    s.push_str(&match key {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "tab" => "⇥".into(),
        "enter" => "↩".into(),
        "escape" => "⎋".into(),
        "backspace" => "⌫".into(),
        "space" => "Space".into(),
        k => k.to_uppercase(),
    });
    s
}

/// Case-insensitive fuzzy match of `query` in `text`. Returns a score
/// (higher is better) and the char positions matched, or None. A substring
/// beats scattered letters; matches at word starts and the start of the
/// text score higher.
pub fn fuzzy_match(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let q: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some((0, vec![]));
    }
    let t: Vec<char> = text
        .chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect();
    let word_start = |i: usize| i == 0 || !t[i - 1].is_alphanumeric();

    // A contiguous run, preferring one that starts a word.
    let runs = (0..t.len()).filter(|&i| t[i..].starts_with(&q));
    if let Some(start) = runs
        .clone()
        .find(|&i| word_start(i))
        .or_else(|| runs.clone().next())
    {
        let score =
            1000 + if start == 0 {
                200
            } else if word_start(start) {
                100
            } else {
                0
            } - start as i32;
        return Some((score, (start..start + q.len()).collect()));
    }

    // Letters in order, each taken at a word start if one is ahead before
    // the next letter is needed, else the first occurrence.
    let mut pos = Vec::with_capacity(q.len());
    let mut from = 0;
    for (qi, &c) in q.iter().enumerate() {
        let rest = &q[qi + 1..];
        let candidates: Vec<usize> = (from..t.len()).filter(|&i| t[i] == c).collect();
        let fits = |i: usize| is_subsequence(rest, &t[i + 1..]);
        let pick = candidates
            .iter()
            .copied()
            .find(|&i| word_start(i) && fits(i))
            .or_else(|| candidates.iter().copied().find(|&i| fits(i)))?;
        pos.push(pick);
        from = pick + 1;
    }
    let starts = pos.iter().filter(|&&i| word_start(i)).count() as i32;
    let gaps: i32 = pos.windows(2).map(|w| (w[1] - w[0] - 1) as i32).sum();
    Some((500 + 20 * starts - gaps - pos[0] as i32, pos))
}

fn is_subsequence(needle: &[char], hay: &[char]) -> bool {
    let mut it = hay.iter();
    needle.iter().all(|c| it.any(|h| h == c))
}

#[cfg(test)]
mod tests {
    use super::{Entry, Target, fuzzy_match, linux_key_label, mac_key_label, rank};
    use gpui::Modifiers;

    /// A ⌘P tab row: `title`, in workspace `ws`, `here` if that's the
    /// workspace you're on.
    fn tab(title: &str, ws: &str, here: bool) -> Entry {
        Entry {
            title: title.to_string().into(),
            subtitle: None,
            keywords: vec![ws.into()],
            keys: None,
            target: Target::Workspace(0),
            icon: None,
            current: false,
            here,
            workspace: Some(ws.to_string().into()),
        }
    }

    fn titles(entries: &[Entry], query: &str, here_only: bool) -> Vec<String> {
        rank(entries, query, |e| !here_only || e.here)
            .into_iter()
            .map(|(i, _)| entries[i].title.to_string())
            .collect()
    }

    #[test]
    fn switcher_scope() {
        let entries = [
            tab("server logs", "billing", true),
            tab("claude", "billing", true),
            tab("server", "search", false),
            tab("notes", "server-migration", false),
        ];
        // Every workspace's tabs, this one's first on a tie; a match on the
        // workspace's name comes last.
        assert_eq!(
            titles(&entries, "server", false),
            ["server logs", "server", "notes"]
        );
        // Narrowed to this workspace.
        assert_eq!(titles(&entries, "server", true), ["server logs"]);
        assert_eq!(titles(&entries, "", true), ["server logs", "claude"]);
    }

    fn score(q: &str, t: &str) -> i32 {
        fuzzy_match(q, t).map(|(s, _)| s).unwrap_or(i32::MIN)
    }

    #[test]
    fn matches_and_positions() {
        assert_eq!(fuzzy_match("", "Split Right"), Some((0, vec![])));
        assert_eq!(
            fuzzy_match("right", "Split Right").unwrap().1,
            vec![6, 7, 8, 9, 10]
        );
        assert_eq!(fuzzy_match("SR", "Split Right").unwrap().1, vec![0, 6]);
        assert_eq!(
            fuzzy_match("ntt", "New Terminal Tab").unwrap().1,
            vec![0, 4, 13]
        );
        assert!(fuzzy_match("xyz", "Split Right").is_none());
        assert!(fuzzy_match("thgir", "Split Right").is_none());
    }

    #[test]
    fn ranking() {
        // A substring beats letters spread out.
        assert!(score("tab", "Next Tab") > score("tab", "Toggle Address Bar"));
        // A word start beats the middle of a word.
        assert!(score("in", "Increase Font Size") > score("in", "Find Next"));
        // Earlier is better.
        assert!(score("split", "Split Down") > score("split", "Something Split"));
        // Word starts beat scattered letters.
        assert!(score("cw", "Close Workspace") > score("cw", "Clear Scrollback Window"));
    }

    #[test]
    fn non_ascii() {
        assert_eq!(fuzzy_match("ž", "Žilvinas").unwrap().1, vec![0]);
        assert!(fuzzy_match("rename", "Rename Workspace…").is_some());
    }

    #[test]
    fn key_labels() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(mac_key_label(&cmd, "}"), "⇧⌘]");
        assert_eq!(mac_key_label(&cmd, "<"), "⇧⌘,");
        assert_eq!(mac_key_label(&cmd_shift, "p"), "⇧⌘P");
        assert_eq!(mac_key_label(&ctrl_shift, "h"), "⌃⇧H");
        assert_eq!(
            mac_key_label(
                &Modifiers {
                    alt: true,
                    platform: true,
                    ..Default::default()
                },
                "left"
            ),
            "⌥⌘←"
        );
        assert_eq!(linux_key_label(&ctrl_shift, "p"), "Ctrl+Shift+P");
        assert_eq!(linux_key_label(&ctrl_shift, "<"), "Ctrl+Shift+,");
        assert_eq!(linux_key_label(&ctrl_shift, "tab"), "Ctrl+Shift+Tab");
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        assert_eq!(linux_key_label(&ctrl_alt, "pagedown"), "Ctrl+Alt+PageDown");
        assert_eq!(linux_key_label(&ctrl_alt, "left"), "Ctrl+Alt+Left");
        assert_eq!(linux_key_label(&cmd, "+"), "Super+Plus");
    }
}
