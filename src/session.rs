//! Session restore: on quit (and every few seconds, layout only) the app
//! writes its windows, workspaces, split tree, tabs, working directories,
//! browser URLs and terminal scrollback to `session.json`; the next launch
//! rebuilds them. Shells start fresh in the saved cwd; their old output is
//! replayed above the new prompt (best effort, like cmux), and a Claude Code
//! session that was running in one is resumed there.
//!
//! `$ABROMUX_SESSION_PATH` overrides the file
//! (default `~/Library/Application Support/abromux/session.json`, or
//! `abromux-nightly/` for the nightly app).
//! `ABROMUX_NO_RESTORE=1` turns it off, as do `ABROMUX_DEMO`/`ABROMUX_SCRIPT` unless
//! a session path is given, so test runs never touch the real session.

use crate::{
    AbroMux,
    workspace::{self, Group, Node, Surface, Workspace},
};
pub use abromux_core::session::*;
use gpui::{App, Axis, Bounds, Context, Pixels, Window, point, px, size};
use gpui_component::WindowExt;
use std::path::PathBuf;

/// Lines of scrollback kept per terminal.
const SCROLLBACK_LINES: usize = 2000;

pub fn path() -> Option<PathBuf> {
    if std::env::var("ABROMUX_NO_RESTORE").is_ok() {
        return None;
    }
    if let Ok(p) = std::env::var("ABROMUX_SESSION_PATH") {
        return Some(p.into());
    }
    if std::env::var("ABROMUX_DEMO").is_ok() || std::env::var("ABROMUX_SCRIPT").is_ok() {
        return None;
    }
    crate::paths::home_var()?;
    Some(crate::channel::support_dir().join("session.json"))
}

pub fn load() -> Option<Session> {
    let path = path()?;
    let local = if path.exists() {
        match read(&path) {
            Ok(s) if !s.workspaces.is_empty() => Some(s),
            Ok(_) => None,
            Err(e) => {
                eprintln!("abromux: ignoring unreadable session: {e}");
                None
            }
        }
    } else {
        None
    };
    // The server keeps the session the app last sent it (abromux_server::
    // control): the app starts from that snapshot when it's newer than its
    // own file, or the file is gone (docs/server-plan.md, phase 2).
    let local_at = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    match server_session() {
        Some((s, at)) if local.is_none() || at > local_at + 2000 => {
            eprintln!(
                "abromux: starting from the server's session (newer than {})",
                path.display()
            );
            Some(s)
        }
        _ => local,
    }
}

/// The session this machine's server keeps, and when the app sent it: read
/// from its saved state, so it's there before the server is (a reboot).
fn server_session() -> Option<(Session, u64)> {
    let state = abromux_server::control::state_path(&abromux_term::hold::socket_path());
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(state).ok()?).ok()?;
    let at = v["session_at"].as_u64()?;
    let s: Session = serde_json::from_value(v["session"].clone()).ok()?;
    (s.version == VERSION && !s.workspaces.is_empty()).then_some((s, at))
}

/// A session file, or why it couldn't be read.
pub fn read(path: &std::path::Path) -> Result<Session, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match serde_json::from_str::<Session>(&text) {
        Ok(s) if s.version == VERSION => Ok(s),
        Ok(s) => Err(format!(
            "{}: session version {} isn't {VERSION}",
            path.display(),
            s.version
        )),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Where `restore-session --from` reads: a channel's session (`stable`,
/// `nightly`, `nightly-<name>`) or a file.
pub fn source(from: &str) -> PathBuf {
    if let Some(p) = named_source(from) {
        return p;
    }
    crate::paths::expand_tilde(from)
}

/// The session a `--from` name stands for, None for a file path.
pub fn named_source(from: &str) -> Option<PathBuf> {
    crate::channel::support_dir_named(from).map(|dir| dir.join("session.json"))
}

/// Write atomically (temp file + rename) so a crash mid-write can't leave a
/// truncated session behind.
pub fn save(session: &Session) {
    let Some(path) = path() else { return };
    let _ = write(session, &path);
}

/// Write `session` to `path` atomically.
pub fn write(session: &Session, path: &std::path::Path) -> std::io::Result<()> {
    let json = serde_json::to_string(session)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    // Only this user's: it has what resumes programs (OSC 7577 records)
    // and held shells' tokens.
    {
        use std::io::Write as _;
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(json.as_bytes())?;
    }
    std::fs::rename(&tmp, path)
}

/// Where a saved window goes.
pub fn window_bounds(w: &WindowState) -> Bounds<Pixels> {
    Bounds::new(point(px(w.x), px(w.y)), size(px(w.width), px(w.height)))
}

impl AbroMux {
    /// The current state; `scrollback` adds every terminal's output, which
    /// is too costly for the periodic save.
    pub(crate) fn snapshot(&self, scrollback: bool, cx: &App) -> Session {
        let mut needed: std::collections::HashSet<gpui::EntityId> =
            std::collections::HashSet::new();
        for n in &self.notifications {
            needed.insert(n.surface);
        }
        needed.extend(self.manual_unread.iter().copied());
        needed.extend(self.activity.keys().copied());
        for ws in &self.workspaces {
            for s in &ws.status {
                if let Some(owner) = s.owner {
                    needed.insert(owner);
                }
            }
        }
        let mut state_ids: std::collections::HashMap<gpui::EntityId, usize> =
            std::collections::HashMap::new();
        for ws in &self.workspaces {
            for s in ws.all_surfaces() {
                let id = s.entity_id();
                if needed.contains(&id) && !state_ids.contains_key(&id) {
                    let next = state_ids.len() + 1;
                    state_ids.insert(id, next);
                }
            }
        }
        let window = self.window_bounds.map(|b| WindowState {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            width: f32::from(b.size.width),
            height: f32::from(b.size.height),
        });
        let workspaces = self
            .workspaces
            .iter()
            .map(|ws| WorkspaceState {
                id: Some(ws.id),
                name: ws.custom_name.clone(),
                auto_name: ws.auto_title.clone(),
                name_surface: ws.name_surface,
                description: ws.description.clone(),
                color: ws.color,
                home: ws.home.as_ref().map(|h| h.to_string_lossy().into_owned()),
                env: ws.env.clone(),
                host: ws.host.clone(),
                worktree: ws.worktree.clone(),
                jira_key: ws.jira_key.clone(),
                mr_key: ws.mr_key.clone(),
                forwards: self
                    .forwards
                    .get(&ws.id)
                    .into_iter()
                    .flatten()
                    .map(|f| abromux_core::session::ForwardState {
                        host: f.host.clone(),
                        port: f.port,
                        local: f.local,
                    })
                    .collect(),
                pinned: pin_states(ws, scrollback, &self.surface_refs, &state_ids, cx),
                status: ws
                    .status
                    .iter()
                    .filter_map(|s| {
                        let owner = match s.owner {
                            Some(id) => Some(*state_ids.get(&id)?),
                            None => None,
                        };
                        Some(StatusState {
                            key: s.key.clone(),
                            value: s.value.clone(),
                            icon: s.icon.clone(),
                            color: s.color,
                            owner,
                            program: s.program,
                        })
                    })
                    .collect(),
                row: Some(ws.rank),
                group: ws
                    .group
                    .and_then(|g| self.groups.iter().position(|x| x.id == g)),
                focused: tab_focus(ws, 0),
                root: node_state(
                    ws.tab_root(0).unwrap(),
                    scrollback,
                    &self.surface_refs,
                    &state_ids,
                    cx,
                ),
                tabs: (1..ws.tab_count())
                    .map(|i| abromux_core::session::WinTabState {
                        focused: tab_focus(ws, i),
                        root: node_state(
                            ws.tab_root(i).unwrap(),
                            scrollback,
                            &self.surface_refs,
                            &state_ids,
                            cx,
                        ),
                    })
                    .collect(),
                active_tab: ws.active_tab,
            })
            .collect();
        let to_ms = |t: std::time::SystemTime| -> u64 {
            t.duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
        };
        let notifications = self
            .notifications
            .iter()
            .filter_map(|n| {
                Some(NotificationState {
                    surface: *state_ids.get(&n.surface)?,
                    title: n.title.clone(),
                    body: n.body.clone(),
                    at_ms: to_ms(n.at),
                    read: n.read,
                    bell: n.bell,
                })
            })
            .collect();
        let mut manual_unread: Vec<usize> = self
            .manual_unread
            .iter()
            .filter_map(|id| state_ids.get(id).copied())
            .collect();
        manual_unread.sort_unstable();
        manual_unread.dedup();
        let mut activity: Vec<ActivityState> = self
            .activity
            .iter()
            .filter_map(|(id, e)| {
                Some(ActivityState {
                    surface: *state_ids.get(id)?,
                    who: e.who.clone(),
                    state: match e.state {
                        crate::activity::State::Blocked => ActivityKind::Blocked,
                        crate::activity::State::Working => ActivityKind::Working,
                        crate::activity::State::Done => ActivityKind::Done,
                    },
                    since_ms: to_ms(e.since),
                    doing: e.doing.clone(),
                    asked: e.asked.clone(),
                    program: e.program,
                    failed: e.failed,
                })
            })
            .collect();
        activity.sort_by_key(|a| a.surface);
        Session {
            version: VERSION,
            window,
            active: self.active,
            sidebar: self.sidebar,
            sidebar_width: self.sidebar_width,
            workspaces,
            groups: self
                .groups
                .iter()
                .map(|g| GroupState {
                    name: g.name.clone(),
                    color: g.color,
                    collapsed: g.collapsed,
                    cleanup: g.cleanup,
                    parent: g
                        .parent
                        .and_then(|p| self.groups.iter().position(|x| x.id == p)),
                    row: Some(g.rank),
                })
                .collect(),
            placements: self.placements.list(),
            notifications,
            manual_unread,
            activity,
        }
    }

    /// Rebuild the saved workspaces. Returns false (and builds nothing) if
    /// the session holds none.
    pub(crate) fn restore(
        &mut self,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let first = self.workspaces.len();
        // Kept for ⌘⇧O without the terminals' output or transient
        // notifications/status, which shouldn't replay on reopen.
        let mut kept = session.clone();
        kept.notifications.clear();
        kept.manual_unread.clear();
        kept.activity.clear();
        for w in &mut kept.workspaces {
            w.status.clear();
            drop_scrollback(&mut w.root);
            for t in &mut w.tabs {
                drop_scrollback(&mut t.root);
            }
        }
        let group_ids = self.new_groups(&session.groups, |_| None);
        let mut restore_ctx = RestoreContext {
            restore_state: true,
            ..Default::default()
        };
        let ids =
            self.add_workspaces_with(session.workspaces, &group_ids, &mut restore_ctx, window, cx);
        let added = ids.iter().flatten().count();
        if added == 0 {
            return false;
        }
        self.launch_session = Some((kept, ids));
        self.sidebar = session.sidebar;
        self.sidebar_width = session
            .sidebar_width
            .clamp(crate::SIDEBAR_MIN, crate::SIDEBAR_MAX);
        self.select_workspace(first + session.active.min(added - 1), window, cx);
        if !session.notifications.is_empty() {
            for n in session.notifications {
                let Some(&(surface, _)) = restore_ctx.refs.get(&n.surface) else {
                    continue;
                };
                self.next_notification += 1;
                let id = self.next_notification;
                self.notifications.push(crate::notification::Notification {
                    id,
                    surface,
                    title: n.title,
                    body: n.body,
                    at: std::time::UNIX_EPOCH + std::time::Duration::from_millis(n.at_ms),
                    read: n.read,
                    bell: n.bell,
                });
            }
            let excess = self
                .notifications
                .len()
                .saturating_sub(crate::notification::KEEP);
            self.notifications.drain(..excess);
        }
        for k in session.manual_unread {
            if let Some(&(surface, _)) = restore_ctx.refs.get(&k) {
                self.manual_unread.insert(surface);
            }
        }
        for a in session.activity {
            let Some(&(surface, live_attached)) = restore_ctx.refs.get(&a.surface) else {
                continue;
            };
            let state = match a.state {
                ActivityKind::Blocked => crate::activity::State::Blocked,
                ActivityKind::Working => crate::activity::State::Working,
                ActivityKind::Done => crate::activity::State::Done,
            };
            if !live_attached
                && matches!(
                    state,
                    crate::activity::State::Working | crate::activity::State::Blocked
                )
            {
                continue;
            }
            self.activity.insert(
                surface,
                crate::activity::Entry {
                    who: a.who,
                    state,
                    since: std::time::UNIX_EPOCH + std::time::Duration::from_millis(a.since_ms),
                    doing: a.doing,
                    asked: a.asked,
                    program: a.program,
                    failed: a.failed,
                },
            );
        }
        // Keep unread notifications/marks on the active tab across restart
        // instead of clearing them on the first render.
        self.last_viewed = self.ws().focused_surface().map(|s| s.entity_id());
        self.refresh_unread(cx);
        true
    }

    /// ⌘⇧O and `restore-session`: add back the workspaces of the session
    /// this launch restored that have been closed since, or, given
    /// `session` (`--from`), those of it that aren't open as they were.
    /// Their groups are rejoined if still there. Returns how many it added.
    pub(crate) fn reopen_session(
        &mut self,
        session: Option<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let from_launch = session.is_none();
        let (saved, launch_ids) = match session {
            Some(s) => (s, None),
            None => match self.launch_session.clone() {
                Some((s, ids)) => (s, Some(ids)),
                None => {
                    window.push_notification("There's no previous session to reopen.", cx);
                    return 0;
                }
            },
        };
        let is_open =
            |this: &Self, id: Option<usize>| id.is_some_and(|id| this.ws_index(id).is_some());
        let wanted: Vec<usize> = match &launch_ids {
            // The launch's own workspaces are known by id, wherever their
            // shells have gone since.
            Some(ids) => (0..saved.workspaces.len())
                .filter(|&i| !is_open(self, ids.get(i).copied().flatten()))
                .collect(),
            // Another session's: by name and layout. Each open workspace
            // accounts for one saved one at most.
            None => {
                let empty_state_ids = std::collections::HashMap::new();
                let mut open: Vec<String> = self
                    .workspaces
                    .iter()
                    .map(|w| {
                        workspace_key(
                            w.custom_name.as_deref(),
                            &node_state(&w.root, false, &self.surface_refs, &empty_state_ids, cx),
                        )
                    })
                    .collect();
                (0..saved.workspaces.len())
                    .filter(|&i| {
                        let w = &saved.workspaces[i];
                        match open
                            .iter()
                            .position(|k| *k == workspace_key(w.name.as_deref(), &w.root))
                        {
                            Some(k) => {
                                open.swap_remove(k);
                                false
                            }
                            None => true,
                        }
                    })
                    .collect()
            }
        };
        // A saved group still on screen is joined again: the group of an
        // open workspace restored from it, or else one of the same name in
        // groups of the same names.
        let saved_label = |g: usize| {
            let (mut names, mut next) = (vec![], Some(g));
            while let Some(g) = next.and_then(|i| saved.groups.get(i))
                && names.len() < saved.groups.len()
            {
                names.push(g.name.as_str());
                next = g.parent;
            }
            names.reverse();
            names.join(" / ")
        };
        let reuse: Vec<Option<usize>> = (0..saved.groups.len())
            .map(|g| {
                let from_member = launch_ids.as_ref().and_then(|ids| {
                    saved
                        .workspaces
                        .iter()
                        .zip(ids)
                        .filter(|(w, _)| w.group == Some(g))
                        .find_map(|(_, id)| id.and_then(|id| self.ws_index(id)))
                        .and_then(|i| self.workspaces[i].group)
                });
                from_member.or_else(|| {
                    let label = saved_label(g);
                    self.groups
                        .iter()
                        .find(|x| workspace::group_label(&self.groups, x.id) == label)
                        .map(|x| x.id)
                })
            })
            .collect();
        let had: Vec<usize> = self.groups.iter().map(|g| g.id).collect();
        let group_ids = self.new_groups(&saved.groups, |g| reuse[g]);
        let states: Vec<WorkspaceState> = wanted
            .iter()
            .map(|&i| saved.workspaces[i].clone())
            .collect();
        let first = self.workspaces.len();
        let ids = self.add_workspaces(states, &group_ids, window, cx);
        // Only the groups those are in come back with them.
        let used: Vec<usize> = self
            .workspaces
            .iter()
            .flat_map(|w| workspace::group_path(&self.groups, w.group))
            .collect();
        self.groups
            .retain(|g| had.contains(&g.id) || used.contains(&g.id));
        if from_launch && let Some((_, launch)) = &mut self.launch_session {
            for (&i, id) in wanted.iter().zip(&ids) {
                launch[i] = *id;
            }
        }
        let added = ids.iter().flatten().count();
        let note = match added {
            0 => "Every workspace of that session is already open.".to_string(),
            1 => "Reopened 1 workspace.".to_string(),
            n => format!("Reopened {n} workspaces."),
        };
        window.push_notification(note, cx);
        if let Some(i) = ids.iter().flatten().find_map(|&id| self.ws_index(id)) {
            self.select_workspace(i, window, cx);
        } else if added > 0 {
            self.select_workspace(first.min(self.workspaces.len() - 1), window, cx);
        }
        cx.notify();
        added
    }

    /// A rank below every row there is.
    fn rows_end(&self) -> i64 {
        let ranks = self.workspaces.iter().map(|w| w.rank);
        ranks
            .chain(self.groups.iter().map(|g| g.rank))
            .max()
            .map_or(0, |r| r.saturating_add(2))
    }

    /// An id for each saved group: `reuse`'s, or a new group.
    fn new_groups(
        &mut self,
        groups: &[GroupState],
        reuse: impl Fn(usize) -> Option<usize>,
    ) -> Vec<usize> {
        let base = self.rows_end();
        self.restored_from = base;
        let mut made = vec![];
        let ids: Vec<usize> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                reuse(i).unwrap_or_else(|| {
                    self.next_group += 1;
                    self.groups.push(Group {
                        color: g.color,
                        collapsed: g.collapsed,
                        cleanup: g.cleanup,
                        rank: g
                            .row
                            .map_or(workspace::UNPLACED, |r| base.saturating_add(r)),
                        ..Group::new(self.next_group, g.name.clone(), None)
                    });
                    made.push((self.next_group, g.parent));
                    self.next_group
                })
            })
            .collect();
        // Once they all have ids.
        for (id, parent) in made {
            if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                g.parent = parent.and_then(|p| ids.get(p).copied());
            }
        }
        ids
    }

    /// Build the saved workspaces after the open ones, each saved group in
    /// the group `group_ids` gives it. Returns the id each one was built as,
    /// None for one that came back empty.
    pub(crate) fn add_workspaces(
        &mut self,
        states: Vec<WorkspaceState>,
        group_ids: &[usize],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Option<usize>> {
        let mut restore_ctx = RestoreContext::default();
        self.add_workspaces_with(states, group_ids, &mut restore_ctx, window, cx)
    }

    fn add_workspaces_with(
        &mut self,
        states: Vec<WorkspaceState>,
        group_ids: &[usize],
        restore_ctx: &mut RestoreContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Option<usize>> {
        // Where `new_groups` put their groups, or below everything.
        let base = if group_ids.is_empty() {
            self.rows_end()
        } else {
            self.restored_from
        };
        // Held shells keep their surface numbers: leave those free.
        for ws in &states {
            self.next_surface = self.next_surface.max(ws.root.max_surface());
            for t in &ws.tabs {
                self.next_surface = self.next_surface.max(t.root.max_surface());
            }
            for p in &ws.pinned {
                self.next_surface = self.next_surface.max(p.max_surface());
            }
        }
        // Each comes back as the workspace it was, unless that number is
        // taken (a workspace open now, or another session's added to this one).
        let mut taken: std::collections::HashSet<usize> =
            self.workspaces.iter().map(|w| w.id).collect();
        let keep: Vec<Option<usize>> = states
            .iter()
            .map(|s| s.id.filter(|id| *id > 0 && taken.insert(*id)))
            .collect();
        self.next_ws = self
            .next_ws
            .max(keep.iter().flatten().copied().max().unwrap_or(0));
        let mut ids = vec![];
        for (at, (state, keep)) in states.into_iter().zip(keep).enumerate() {
            let id = keep.unwrap_or_else(|| {
                self.next_ws += 1;
                self.next_ws
            });
            // Its new shells get the folder's env before it's in the list.
            let home = state.home.map(std::path::PathBuf::from);
            self.building_home = home.clone();
            self.building_env = state.env.clone();
            self.building_host = state.host.clone();
            let mut rebuilt = Vec::new();
            let saved_tabs = std::iter::once((0usize, state.root, state.focused)).chain(
                state
                    .tabs
                    .into_iter()
                    .enumerate()
                    .map(|(i, t)| (i + 1, t.root, t.focused)),
            );
            for (orig_idx, node_state, focused_idx) in saved_tabs {
                if let Some(r) = self.build_node(node_state, id, restore_ctx, window, cx) {
                    let panes: Vec<usize> = r.panes().map(|p| p.id).collect();
                    let focused_pane = panes
                        .get(focused_idx)
                        .or(panes.first())
                        .copied()
                        .unwrap_or(0);
                    rebuilt.push((orig_idx, r, focused_pane));
                }
            }
            self.building_home = None;
            self.building_env.clear();
            self.building_host = None;
            if rebuilt.is_empty() {
                ids.push(None);
                continue;
            }
            let active_tab = rebuilt
                .iter()
                .position(|(oi, _, _)| *oi == state.active_tab)
                .or_else(|| rebuilt.iter().position(|(oi, _, _)| *oi > state.active_tab))
                .unwrap_or(rebuilt.len() - 1);
            let mut rebuilt = rebuilt.into_iter();
            let (_, root, focused_pane) = rebuilt.next().unwrap();
            let mut ws = Workspace::new(id, state.name, root, focused_pane);
            for (_, root, focused_pane) in rebuilt {
                ws.win_tabs.push(Some(crate::workspace::WinTab {
                    root,
                    focused_pane,
                    zoom: None,
                }));
            }
            ws.activate_tab(active_tab);
            ws.auto_title = state.auto_name;
            ws.name_surface = state
                .name_surface
                .map(|n| restore_ctx.surface_remap.get(&n).copied().unwrap_or(n));
            ws.description = state.description;
            ws.color = state.color;
            ws.home = home;
            ws.env = state.env;
            ws.host = state.host;
            ws.worktree = state.worktree;
            ws.jira_key = state.jira_key;
            ws.mr_key = state.mr_key;
            // Its forwarded ports, at the same port here if it's free.
            for f in state.forwards {
                let started = crate::forward::Forward::start(&f.host, f.port, Some(f.local))
                    .or_else(|_| crate::forward::Forward::start(&f.host, f.port, None));
                if let Ok(fw) = started {
                    self.forwards.entry(id).or_default().push(fw);
                }
            }
            for pin in state.pinned {
                if let Some((pane, tab)) = pin.at {
                    let id = ws
                        .panes()
                        .nth(pane)
                        .and_then(|p| p.tabs.get(tab))
                        .map(|s| s.entity_id());
                    if let Some(id) = id {
                        ws.pin(id);
                    }
                } else if let Some(tab) = pin.hidden {
                    let surface = self.build_tab(tab, id, restore_ctx, window, cx);
                    if let Surface::Browser(b) = &surface {
                        b.update(cx, |b, cx| b.set_shown(false, cx));
                    }
                    let pane = pin
                        .pane
                        .and_then(|i| ws.panes().nth(i))
                        .map_or(ws.focused_pane, |p| p.id);
                    ws.pin(surface.entity_id());
                    ws.hidden.push(crate::workspace::Hidden {
                        surface,
                        pane,
                        index: pin.index,
                    });
                }
            }
            if restore_ctx.restore_state {
                for s in state.status {
                    match s.owner {
                        None => ws.status.push(crate::workspace::Status {
                            key: s.key,
                            value: s.value,
                            icon: s.icon,
                            color: s.color,
                            owner: None,
                            program: s.program,
                        }),
                        Some(ref_id) => {
                            let Some(&(owner_id, live_attached)) = restore_ctx.refs.get(&ref_id)
                            else {
                                continue;
                            };
                            if !live_attached
                                && matches!(
                                    s.color,
                                    Some(crate::status::RUNNING | crate::status::WARNING)
                                )
                            {
                                continue;
                            }
                            let key = if !s.program {
                                remap_status_key(&s.key, &restore_ctx.surface_remap)
                            } else {
                                s.key
                            };
                            ws.status.push(crate::workspace::Status {
                                key,
                                value: s.value,
                                icon: s.icon,
                                color: s.color,
                                owner: Some(owner_id),
                                program: s.program,
                            });
                        }
                    }
                }
            }
            ws.group = state.group.and_then(|g| group_ids.get(g).copied());
            ws.rank = base.saturating_add(state.row.unwrap_or(2 * at as i64));
            self.workspaces.push(ws);
            ids.push(Some(id));
        }
        crate::workspace::tidy_groups(&mut self.workspaces, &mut self.groups);
        ids
    }

    fn build_node(
        &mut self,
        state: NodeState,
        ws: usize,
        restore_ctx: &mut RestoreContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Node> {
        match state {
            NodeState::Pane { active, tabs } => {
                let tabs: Vec<Surface> = tabs
                    .into_iter()
                    .map(|t| self.build_tab(t, ws, restore_ctx, window, cx))
                    .collect();
                self.leaf_node(tabs, active)
            }
            NodeState::Split {
                vertical,
                ratio,
                children,
            } => {
                let [a, b] = *children;
                let a = self.build_node(a, ws, restore_ctx, window, cx);
                let b = self.build_node(b, ws, restore_ctx, window, cx);
                let axis = if vertical {
                    Axis::Vertical
                } else {
                    Axis::Horizontal
                };
                self.split_node(axis, ratio, a, b)
            }
        }
    }

    fn build_tab(
        &mut self,
        state: TabState,
        ws: usize,
        restore_ctx: &mut RestoreContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Surface {
        let (s, name, ref_id, old_surface) = match state {
            TabState::Terminal {
                cwd,
                font_size,
                scrollback,
                agent,
                resume,
                name,
                held,
                host,
                surface,
                edit,
                page,
                page_in_shell,
                ref_id,
            } => {
                // A browser tab: the server's terminal-browser if it still
                // runs (its page as it was), else one on its page, in
                // whichever engine is set now.
                if let Some(url) = page.as_deref().filter(|_| !page_in_shell) {
                    let keep = host.is_none()
                        && crate::settings::terminal_browser(url, cx)
                        && !crate::markdown::is_markdown_url(url);
                    let s = surface
                        .zip(held)
                        .filter(|_| keep)
                        .and_then(|a| self.make_terminal_browser(ws, url, Some(a), window, cx))
                        .unwrap_or_else(|| self.make_browser(url, window, cx));
                    (s, name, ref_id, surface)
                } else {
                    // A remote terminal's folder is on its host: the server
                    // checks it there.
                    let cwd =
                        (host.is_some() || std::path::Path::new(&cwd).is_dir()).then_some(cwd);
                    // An editor whose file is still there; else a shell, as the
                    // editor exiting would have left nothing to come back to.
                    let editor = edit
                        .map(std::path::PathBuf::from)
                        .filter(|f| f.is_file())
                        .and_then(|f| self.make_editor(ws, &f, cwd.clone(), window, cx).ok());
                    if let Some(s) = editor {
                        if let (Some(size), Surface::Terminal(t)) = (font_size, &s) {
                            t.update(cx, |t, cx| t.restore(None, Some(size), None, None, cx));
                        }
                        (s, name, ref_id, None)
                    } else {
                        let attach = surface.zip(held);
                        // What a new shell runs: the command a program here reported
                        // (OSC 7577), else the agent's. One program comes back in
                        // the shell's foreground, so the nearest the shell wins: the
                        // agent when the program ran under it, else the program (the
                        // agent ran under it, or was a stopped job beside it).
                        let agent_restart = agent.as_ref().and_then(|a| a.restart());
                        let program = resume
                            .as_ref()
                            .and_then(|r| r.best())
                            .filter(|r| !(r.under_agent && agent_restart.is_some()))
                            .map(abromux_core::program_resume::Restart::from);
                        // A terminal-browser started in it opens its page again, in
                        // front of whatever ran under it.
                        let browser = page
                            .as_deref()
                            .filter(|_| page_in_shell)
                            .and_then(crate::terminal_browser::reopen);
                        let restart = browser.clone().or(program.clone()).or(agent_restart);
                        let opts = crate::TerminalOpts {
                            cwd,
                            attach,
                            host,
                            resume: restart.clone(),
                            ..Default::default()
                        };
                        let s = self.make_terminal(ws, opts, window, cx);
                        if let Surface::Terminal(t) = &s {
                            t.update(cx, |t, cx| {
                                if t.attached {
                                    // It ran on: its screen, agent and records are
                                    // still there.
                                    t.restore(None, font_size, None, None, cx);
                                    t.agent = agent;
                                    if let Some(r) = resume {
                                        t.load_resume(r, cx);
                                    }
                                } else {
                                    let agent =
                                        agent.filter(|_| program.is_none() && browser.is_none());
                                    t.restore(
                                        scrollback.as_deref(),
                                        font_size,
                                        agent,
                                        restart.as_ref(),
                                        cx,
                                    )
                                }
                            });
                        }
                        (s, name, ref_id, surface)
                    }
                }
            }
            // terminal-browser can't take the built-in browser's history.
            TabState::Browser {
                url, name, ref_id, ..
            } if crate::settings::terminal_browser(&url, cx)
                && !crate::markdown::is_markdown_url(&url)
                && !crate::claude_chat::is_chat_url(&url)
                && !crate::vscode::is_vscode_url(&url) =>
            {
                (self.make_browser(&url, window, cx), name, ref_id, None)
            }
            TabState::Browser {
                url,
                name,
                history,
                zoom,
                ref_id,
            } => {
                let s = match history {
                    Some(h) => {
                        // A Markdown tab is one from the start (its scheme is
                        // set up then); others start blank under their history.
                        let first = if crate::markdown::is_markdown_url(&url) {
                            url.as_str()
                        } else {
                            ""
                        };
                        let s = self.make_browser(first, window, cx);
                        if let Surface::Browser(b) = &s {
                            b.update(cx, |b, cx| {
                                if b.restore_history(&h, cx) {
                                    b.url = url;
                                } else if !url.is_empty() {
                                    b.navigate(&url, cx);
                                }
                            });
                        }
                        s
                    }
                    None => self.make_browser(&url, window, cx),
                };
                if let (Some(zoom), Surface::Browser(b)) = (zoom, &s) {
                    b.update(cx, |b, cx| b.set_zoom(zoom, cx));
                }
                (s, name, ref_id, None)
            }
            TabState::Plugin {
                plugin,
                state,
                name,
                ref_id,
            } => match self.make_plugin(&plugin, &state, window, cx) {
                Ok(s) => (s, name, ref_id, None),
                // Not built in any more, or it can't open what it saved: keep
                // the pane, with a terminal that says why.
                Err(e) => {
                    eprintln!("restoring a {plugin} tab: {e:#}");
                    let s = self.make_terminal(ws, crate::TerminalOpts::default(), window, cx);
                    (s, Some(format!("{plugin} (not restored)")), ref_id, None)
                }
            },
        };
        if let Some(k) = ref_id {
            let live_attached = matches!(&s, Surface::Terminal(t) if t.read(cx).attached);
            restore_ctx.refs.insert(k, (s.entity_id(), live_attached));
        }
        if let Some(old) = old_surface
            && let Some(&actual) = self.surface_refs.get(&s.entity_id())
            && actual != old
        {
            restore_ctx.surface_remap.insert(old, actual);
        }
        if name.is_some() {
            s.set_custom_title(name, cx);
        }
        s
    }
}

#[derive(Default)]
struct RestoreContext {
    restore_state: bool,
    refs: std::collections::HashMap<usize, (gpui::EntityId, bool)>,
    surface_remap: std::collections::HashMap<usize, usize>,
}

/// Update the `"<label> <surface>"` suffix of an agent pill key when an
/// unattached restored terminal got a new surface number.
fn remap_status_key(key: &str, remap: &std::collections::HashMap<usize, usize>) -> String {
    if let Some((prefix, num)) = key.rsplit_once(' ')
        && let Ok(old) = num.parse::<usize>()
        && let Some(&new) = remap.get(&old)
    {
        return format!("{prefix} {new}");
    }
    key.to_string()
}

type Refs = std::collections::HashMap<gpui::EntityId, usize>;

/// Workspace `ws`'s pinned tabs: where each is in the layout, or, for a
/// hidden one, the tab itself.
fn pin_states(
    ws: &crate::workspace::Workspace,
    scrollback: bool,
    refs: &Refs,
    state_ids: &Refs,
    cx: &App,
) -> Vec<abromux_core::session::PinState> {
    use abromux_core::session::PinState;
    let panes: Vec<&crate::workspace::Pane> = ws.panes().collect();
    ws.pinned
        .iter()
        .filter_map(|&id| {
            if let Some(h) = ws.hidden.iter().find(|h| h.surface.entity_id() == id) {
                return Some(PinState {
                    at: None,
                    hidden: Some(tab_state(&h.surface, scrollback, refs, state_ids, cx)),
                    pane: panes.iter().position(|p| p.id == h.pane),
                    index: h.index.min(u32::MAX as usize),
                });
            }
            panes.iter().enumerate().find_map(|(pi, p)| {
                let ti = p.tabs.iter().position(|s| s.entity_id() == id)?;
                Some(PinState {
                    at: Some((pi, ti)),
                    hidden: None,
                    pane: None,
                    index: 0,
                })
            })
        })
        .collect()
}

fn node_state(node: &Node, scrollback: bool, refs: &Refs, state_ids: &Refs, cx: &App) -> NodeState {
    match node {
        Node::Leaf(p) => NodeState::Pane {
            active: p.active,
            tabs: p
                .tabs
                .iter()
                .map(|s| tab_state(s, scrollback, refs, state_ids, cx))
                .collect(),
        },
        Node::Split {
            axis,
            ratio,
            children,
            ..
        } => NodeState::Split {
            vertical: *axis == Axis::Vertical,
            ratio: *ratio,
            children: Box::new([
                node_state(&children[0], scrollback, refs, state_ids, cx),
                node_state(&children[1], scrollback, refs, state_ids, cx),
            ]),
        },
    }
}

fn tab_state(s: &Surface, scrollback: bool, refs: &Refs, state_ids: &Refs, cx: &App) -> TabState {
    let ref_id = state_ids.get(&s.entity_id()).copied();
    match s {
        Surface::Terminal(t) => {
            let surface = refs.get(&t.entity_id()).copied();
            let t = t.read(cx);
            let held = t.held_id();
            // The page terminal-browser shows in it, and whether it ran in
            // the tab's shell rather than being the tab.
            let page = t.app.as_ref().and_then(|a| a.page_url()).map(String::from);
            let page_in_shell = t.app.as_ref().is_some_and(|a| !a.saves_as_page());
            // A browser tab the server isn't keeping comes back as a browser
            // tab on that page, in whichever engine is set then.
            if let Some(url) = &page
                && !page_in_shell
                && (held.is_none() || t.host.is_some())
            {
                return TabState::Browser {
                    url: url.clone(),
                    name: t.custom_title.clone(),
                    history: None,
                    zoom: None,
                    ref_id,
                };
            }
            let edit = t
                .app
                .as_ref()
                .and_then(|a| a.edits())
                .map(|f| f.to_string_lossy().into_owned());
            let agent = t
                .agent
                .clone()
                .filter(crate::agent::Agent::alive)
                .or_else(|| {
                    (scrollback && t.host.is_none())
                        .then(|| {
                            t.shell_pid().and_then(|pid| {
                                crate::claude_chat::running_under(
                                    pid,
                                    crate::settings::claude_config_dir(cx).as_deref(),
                                )
                            })
                        })
                        .flatten()
                        .map(|r| abromux_core::agent::Agent {
                            kind: abromux_core::agent::Kind::Claude.as_str().into(),
                            session_id: r.session,
                            cwd: r.cwd.to_string_lossy().into_owned(),
                            permission_mode: None,
                            pid: None,
                        })
                });
            TabState::Terminal {
                surface: surface.filter(|_| held.is_some()),
                held,
                host: t.host.clone(),
                cwd: t.live_cwd(),
                font_size: Some(t.font_size()),
                // An editor draws its screen again; its old one would only
                // show under it.
                // So does a page.
                scrollback: (scrollback && edit.is_none() && page.is_none())
                    .then(|| t.scrollback_vt(SCROLLBACK_LINES))
                    .flatten(),
                edit,
                page,
                page_in_shell,
                agent,
                resume: t.saved_resume(),
                name: t.custom_title.clone(),
                ref_id,
            }
        }
        // A VS Code tab comes back on its folder (VS Code keeps which files
        // were open), through whichever server runs then.
        Surface::Browser(b) if let Some(t) = &b.read(cx).vscode => TabState::Browser {
            url: crate::vscode::tab_url(&crate::vscode::Target::folder(&t.folder)),
            name: b.read(cx).custom_title.clone(),
            history: None,
            zoom: Some(b.read(cx).zoom()).filter(|&z| z != 1.0),
            ref_id,
        },
        Surface::Browser(b) => TabState::Browser {
            url: b.read(cx).url.clone(),
            name: b.read(cx).custom_title.clone(),
            history: scrollback.then(|| b.read(cx).history_state(cx)).flatten(),
            zoom: Some(b.read(cx).zoom()).filter(|&z| z != 1.0),
            ref_id,
        },
        Surface::Plugin(p) => TabState::Plugin {
            plugin: p.plugin().into(),
            state: p.save(cx),
            name: p.custom_title(),
            ref_id,
        },
    }
}

/// Index of window tab `i`'s focused pane in its tree's order.
fn tab_focus(ws: &Workspace, i: usize) -> usize {
    let (Some(root), Some(f)) = (ws.tab_root(i), ws.tab_focused_pane(i)) else {
        return 0;
    };
    root.panes().position(|p| p.id == f).unwrap_or(0)
}
