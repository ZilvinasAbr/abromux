//! The phone app's calls, answered by the server itself (docs/server-plan.md,
//! phase 7): with no app on this machine (a Linux host, or a Mac whose app
//! is closed), from the model and the server's own terminals.
//!
//! An app on this machine answers them as it always has (its views are the
//! truth there). An app linked from another machine isn't asked: a phone on
//! this server sees this server's workspaces.
//!
//! Here, on the server's loop: the tree, groups, notifications, and making
//! workspaces and tabs (the server starts the shell, then changes the model,
//! which an app that attaches later follows). Streaming a terminal and
//! typing into it are the phone module's (`phone::alone`), over the
//! server's own socket.

use crate::control::Source;
use crate::{Server, Term, phone, set_nonblocking, spawn};
use abromux_model::{Event, Node, Stamped, Tab, Workspace};
use serde_json::{Value, json};

/// What only the app does, said instead of an error about the method.
const NEEDS_APP: &str = "that needs the AbroMux app on this machine";

/// The methods answered here: the phone's (phone::alone has the rest).
pub const METHODS: &[&str] = &[
    "workspace.tree",
    "group.list",
    "workspace.create",
    "surface.create",
    "surface.close",
    "notification.list",
    "notification.mark_read",
    "notification.clear",
    "action.list",
    "action.run",
    "folder.create",
    "folder.clean_up",
    "surface.chat",
    "phone.term",
];

/// A phone is asking (phone access sets `client` on its calls).
pub fn from_phone(params: &Value) -> bool {
    params["client"]
        .as_str()
        .is_some_and(|c| c.starts_with("phone:"))
}

pub(crate) fn num(r: &str, kind: &str) -> Option<u64> {
    r.strip_prefix(kind)?.strip_prefix(':')?.parse().ok()
}

fn panes(n: &Node, out: &mut Vec<(u64, Vec<Tab>, usize)>) {
    match n {
        Node::Pane { id, tabs, active } => out.push((*id, tabs.clone(), *active)),
        Node::Split { children, .. } => {
            panes(&children[0], out);
            panes(&children[1], out);
        }
    }
}

fn max_pane(n: &Node) -> u64 {
    let mut v = vec![];
    panes(n, &mut v);
    v.iter().map(|p| p.0).max().unwrap_or(0)
}

/// The workspace a change is to (None: the selection).
fn changed(e: &Event) -> Option<u64> {
    match e {
        Event::Workspace { workspace, .. } => Some(workspace.id),
        Event::Removed { id } => Some(*id),
        Event::Selected { .. } => None,
    }
}

/// The group refs: `group:N` by first appearance of each name.
fn groups(ws: &[Workspace]) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for w in ws {
        if let Some(g) = &w.group
            && !names.contains(g)
        {
            names.push(g.clone());
        }
    }
    names
}

impl Server {
    /// A phone's call, when no app on this machine answers it.
    pub(crate) fn alone(&mut self, method: &str, p: &Value) -> Option<Result<Value, String>> {
        if !METHODS.contains(&method) {
            return None;
        }
        Some(match method {
            "workspace.tree" => Ok(self.tree(p)),
            "group.list" => {
                let ws = &self.state.model.workspaces;
                Ok(json!(
                    groups(ws)
                        .iter()
                        .enumerate()
                        .map(|(i, name)| json!({
                            "ref": format!("group:{}", i + 1),
                            "name": name,
                            "color": null,
                            "collapsed": false,
                            "workspaces": ws.iter()
                                .filter(|w| w.group.as_ref() == Some(name))
                                .map(|w| format!("workspace:{}", w.id))
                                .collect::<Vec<_>>(),
                        }))
                        .collect::<Vec<_>>()
                ))
            }
            "notification.list" => Ok(self
                .state
                .handle(&json!({ "method": method, "params": p }))["result"]
                .clone()),
            // The server keeps notifications as they came; read or not is
            // the app's to track.
            "notification.mark_read" | "notification.clear" => Ok(json!({ "ok": true })),
            // init.lua's actions are the app's; workspace folders are the
            // server's commands (commands.rs), listed as the app lists
            // its built-in ones.
            "action.list" => Ok(json!([
                { "name": "new_workspace_folder", "builtin": true },
                { "name": "clean_up_workspace_folder", "builtin": true },
            ])),
            "folder.create" => self.command(
                "command.run",
                &json!({
                    "command": "workspace.folder.new",
                    "input": p["name"].as_str().map(String::from)
                        .unwrap_or_else(abromux_core::folder::random_name),
                    "focus": p["focus"],
                }),
            ),
            "folder.clean_up" => self.command(
                "command.run",
                &json!({ "command": "workspace.folder.clean_up", "workspace": p["workspace"] }),
            ),
            "action.run" | "surface.chat" => Err(NEEDS_APP.into()),
            "workspace.create" => self.new_workspace(p),
            "surface.create" => self.new_tab(p),
            "surface.close" => self.close_tab(p),
            "phone.term" => self.term_of(p),
            _ => return None,
        })
    }

    /// `workspace.tree`, as the app describes it (the parts a phone shows).
    fn tree(&self, p: &Value) -> Value {
        let m = &self.state.model;
        let group_refs = groups(&m.workspaces);
        let all = p["all"] == true;
        let one = p["workspace"].as_str().and_then(|r| num(r, "workspace"));
        let pick = m
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                all || one.map_or(m.selected == Some(w.id) || m.selected.is_none(), |n| n == w.id)
            });
        json!(
            pick.map(|(i, w)| {
                let mut ps = vec![];
                panes(&w.layout, &mut ps);
                json!({
                    "ref": format!("workspace:{}", w.id),
                    "index": i,
                    "name": w.name,
                    "selected": m.selected == Some(w.id),
                    "unread": w.unread,
                    "cwd": w.cwd,
                    "branch": w.branch,
                    "pane_count": ps.len(),
                    "description": w.description,
                    "color": w.color,
                    "group": w.group.as_ref().and_then(|g| group_refs.iter().position(|n| n == g))
                        .map(|i| format!("group:{}", i + 1)),
                    "home": w.folder,
                    "host": w.host,
                    "status": w.status.iter().map(|s| json!({
                        "key": s.key, "value": s.value, "color": s.color, "icon": s.icon,
                    })).collect::<Vec<_>>(),
                    "progress": w.progress.as_ref().map(|p| json!({ "value": p.value, "label": p.label })),
                    "panes": ps.iter().enumerate().map(|(pi, (id, tabs, active))| json!({
                        "ref": format!("pane:{id}"),
                        "index": pi,
                        "focused": pi == 0,
                        "surfaces": tabs.iter().enumerate().map(|(ti, t)| self.describe(t, ti == *active)).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>()
        )
    }

    fn describe(&self, t: &Tab, active: bool) -> Value {
        let term = t.held.as_ref().and_then(|id| self.terms.get(id));
        let title = term
            .map(|t| t.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.title.clone());
        let mut v = json!({
            "ref": format!("surface:{}", t.surface),
            "title": title,
            "active": active,
            "type": t.kind,
        });
        if let Some(term) = term {
            v["cwd"] = json!(term.cwd);
        }
        if let Some(u) = &t.url {
            v["url"] = json!(u);
        }
        // A terminal only the app can show (on another machine, or gone).
        if t.kind == "terminal" && term.is_none() {
            v["unavailable"] = json!(true);
        }
        v
    }

    /// The tab and terminal a surface is.
    fn find_tab(&self, surface: &str) -> Option<(usize, Tab)> {
        let n = num(surface, "surface")?;
        self.state.model.workspaces.iter().enumerate().find_map(|(wi, w)| {
            w.layout
                .tabs()
                .into_iter()
                .find(|t| t.surface == n)
                .map(|t| (wi, t.clone()))
        })
    }

    /// `phone.term`: the server's terminal a surface is, for streaming it
    /// and typing into it.
    fn term_of(&self, p: &Value) -> Result<Value, String> {
        let s = p["surface"].as_str().ok_or("missing surface")?;
        let (_, tab) = self.find_tab(s).ok_or_else(|| format!("no surface {s}"))?;
        let id = tab
            .held
            .filter(|id| self.terms.contains_key(id))
            .ok_or_else(|| {
                if tab.kind == "terminal" {
                    "that terminal isn't on this server".to_string()
                } else {
                    format!("a {} tab needs the AbroMux app on this machine", tab.kind)
                }
            })?;
        let t = &self.terms[&id];
        Ok(json!({ "id": id, "cols": t.size.0, "rows": t.size.1, "title": t.title }))
    }

    /// A new terminal on this server, nobody attached yet: the server
    /// reads it (into its parser or backlog) until someone streams it.
    fn new_term(&mut self, ws: u64, surface: u64, cwd: Option<&str>, command: Option<&str>) -> Result<String, String> {
        let req = json!({
            "argv": [],
            "command": command,
            "cwd": cwd,
            "cols": 80,
            "rows": 24,
            "env": [
                ["TERM", "xterm-256color"],
                ["COLORTERM", "truecolor"],
                ["TERM_PROGRAM", "abromux"],
                ["ABROMUX_SURFACE_ID", format!("surface:{surface}")],
                ["ABROMUX_WORKSPACE_ID", format!("workspace:{ws}")],
            ],
        });
        let mut t: Term = spawn(&req, true, self.opts.control.as_deref())?;
        set_nonblocking(t.master.as_raw_fd().unwrap_or(-1), true);
        t.start_parsing(None);
        self.next_term += 1;
        let id = format!("{}-{}", std::process::id(), self.next_term);
        self.terms.insert(id.clone(), t);
        Ok(id)
    }

    /// The next free `surface:N` (and pane, workspace) in the model.
    fn next_ids(&self) -> (u64, u64, u64) {
        let ws = &self.state.model.workspaces;
        let w = ws.iter().map(|w| w.id).max().unwrap_or(0) + 1;
        let s = ws
            .iter()
            .flat_map(|w| w.layout.tabs())
            .map(|t| t.surface)
            .max()
            .unwrap_or(0)
            + 1;
        let p = ws.iter().map(|w| max_pane(&w.layout)).max().unwrap_or(0) + 1;
        (w, s, p)
    }

    pub(crate) fn change(&mut self, events: Vec<Event>) {
        let stamped = self.state.commit(events, Source::Client);
        self.publish(&stamped);
        // An app linked from another machine follows, as it does a client's;
        // one that attaches later follows them then.
        self.tell_app(&stamped);
    }

    /// Client changes for the app's views to follow: to the app, if one is
    /// attached, and kept for the next app while none is, or until this one
    /// says it followed them (`followed`): an app that ends before its
    /// views did would leave the next one without them.
    pub(crate) fn tell_app(&mut self, stamped: &[Stamped]) {
        let app = self.app.filter(|a| self.clients.contains_key(a));
        if app.is_none() || self.app_acks {
            self.keep_away(stamped);
        }
        if let Some(app) = app {
            if let Some(a) = self.clients.get_mut(&app) {
                a.reply(json!({ "applied": stamped, "from": "client" }));
            }
            self.flush(app);
        }
    }

    /// Kept for the next app: only the last change to each workspace
    /// matters, so a host no app comes to doesn't keep every one.
    fn keep_away(&mut self, stamped: &[Stamped]) {
        for s in stamped {
            let id = changed(&s.event);
            self.away.retain(|k| match (&k.event, id) {
                (Event::Selected { .. }, None) => false,
                (e, Some(i)) => changed(e) != Some(i),
                _ => true,
            });
            self.away.push(s.clone());
        }
    }

    /// What was kept for the app, as the model has it now: the app that
    /// replays it may come after others changed the same workspaces.
    pub(crate) fn replay(&self) -> Vec<Stamped> {
        let m = &self.state.model;
        self.away
            .iter()
            .map(|s| {
                let event = match changed(&s.event) {
                    None => Event::Selected { id: m.selected },
                    Some(id) => match m.workspaces.iter().position(|w| w.id == id) {
                        Some(index) => Event::Workspace {
                            index,
                            workspace: Box::new(m.workspaces[index].clone()),
                        },
                        None => Event::Removed { id },
                    },
                };
                Stamped { seq: s.seq, event }
            })
            .collect()
    }

    /// `workspace.create`: a workspace on this server, with a shell.
    pub(crate) fn new_workspace(&mut self, p: &Value) -> Result<Value, String> {
        let (wid, sid, pid) = self.next_ids();
        let cwd = p["cwd"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| abromux_core::paths::home().to_string_lossy().into_owned());
        let command = p["command"].as_str();
        let id = self.new_term(wid, sid, Some(&cwd), command)?;
        let name = p["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                let shown = cwd.replace(&*abromux_core::paths::home().to_string_lossy(), "~");
                format!("{}: {shown}", phone::host().name)
            });
        let shell = abromux_core::paths::user_shell();
        let title = command
            .map(String::from)
            .unwrap_or_else(|| shell.rsplit('/').next().unwrap_or("shell").to_string());
        let w = Workspace {
            id: wid,
            name,
            cwd: Some(cwd),
            layout: Node::Pane {
                id: pid,
                tabs: vec![Tab {
                    surface: sid,
                    kind: "terminal".into(),
                    title,
                    held: Some(id),
                    ..Default::default()
                }],
                active: 0,
            },
            ..Default::default()
        };
        let index = self.state.model.workspaces.len();
        let mut events = vec![Event::Workspace {
            index,
            workspace: Box::new(w),
        }];
        if p["focus"] != false {
            events.push(Event::Selected { id: Some(wid) });
        }
        self.change(events);
        Ok(json!({ "ref": format!("workspace:{wid}"), "surface": format!("surface:{sid}") }))
    }

    /// `surface.create`: a terminal tab (`claude`: one running Claude Code)
    /// in a workspace's pane.
    pub(crate) fn new_tab(&mut self, p: &Value) -> Result<Value, String> {
        let kind = p["type"].as_str().unwrap_or("terminal");
        let command = match kind {
            "terminal" => p["command"].as_str().map(String::from),
            "claude" => Some("claude".into()),
            k => return Err(format!("a {k} tab {NEEDS_APP}")),
        };
        let m = &self.state.model;
        let wi = match p["workspace"].as_str().and_then(|r| num(r, "workspace")) {
            Some(n) => m.workspaces.iter().position(|w| w.id == n),
            None => m
                .selected
                .and_then(|s| m.workspaces.iter().position(|w| w.id == s)),
        }
        .ok_or("no such workspace")?;
        let want_pane = p["pane"].as_str().and_then(|r| num(r, "pane"));
        let (_, sid, _) = self.next_ids();
        let w = &self.state.model.workspaces[wi];
        // A workspace on another machine (a Mac's server has the app's
        // workspaces on its hosts too): a shell here would only look like
        // it's there. One with a host whose terminals are here is this
        // machine's (an app names this server's host on what it makes here).
        if w.host.is_some()
            && !w
                .layout
                .tabs()
                .iter()
                .any(|t| t.held.as_ref().is_some_and(|h| self.terms.contains_key(h)))
        {
            return Err("that workspace is on another machine: a tab there needs the AbroMux app".into());
        }
        let wid = w.id;
        let cwd = p["cwd"]
            .as_str()
            .map(String::from)
            .or_else(|| w.cwd.clone());
        let id = self.new_term(wid, sid, cwd.as_deref(), command.as_deref())?;
        let mut w = self.state.model.workspaces[wi].clone();
        let tab = Tab {
            surface: sid,
            kind: "terminal".into(),
            title: command.unwrap_or_else(|| {
                let shell = abromux_core::paths::user_shell();
                shell.rsplit('/').next().unwrap_or("shell").to_string()
            }),
            held: Some(id),
            ..Default::default()
        };
        // Into the pane asked for, else the first.
        fn add(n: &mut Node, want: Option<u64>, tab: &mut Option<Tab>, focus: bool) {
            match n {
                Node::Pane { id, tabs, active } => {
                    if want.is_none_or(|w| w == *id)
                        && let Some(t) = tab.take()
                    {
                        tabs.push(t);
                        if focus {
                            *active = tabs.len() - 1;
                        }
                    }
                }
                Node::Split { children, .. } => {
                    add(&mut children[0], want, tab, focus);
                    add(&mut children[1], want, tab, focus);
                }
            }
        }
        let mut tab = Some(tab);
        let focus = p["focus"] != false;
        add(&mut w.layout, want_pane, &mut tab, focus);
        if tab.is_some() {
            add(&mut w.layout, None, &mut tab, focus);
        }
        self.change(vec![Event::Workspace {
            index: wi,
            workspace: Box::new(w),
        }]);
        Ok(json!({ "ref": format!("surface:{sid}"), "workspace": format!("workspace:{wid}") }))
    }

    /// `surface.close`: its terminal ends, and the tab goes (the workspace
    /// too, with its last tab).
    pub(crate) fn close_tab(&mut self, p: &Value) -> Result<Value, String> {
        let s = p["surface"].as_str().ok_or("missing surface")?;
        let (_, tab) = self.find_tab(s).ok_or_else(|| format!("no surface {s}"))?;
        if let Some(id) = &tab.held
            && let Some(t) = self.terms.get_mut(id)
        {
            let _ = t.child.kill();
        }
        self.drop_tab(tab.surface);
        Ok(json!({ "ok": true }))
    }

    /// A tab leaves the model; an empty workspace with it.
    pub(crate) fn drop_tab(&mut self, surface: u64) {
        fn remove(n: Node, surface: u64) -> Option<Node> {
            match n {
                Node::Pane { id, mut tabs, active } => {
                    // The active tab stays active: one before it going
                    // moves it down by one.
                    let at = tabs.iter().position(|t| t.surface == surface);
                    tabs.retain(|t| t.surface != surface);
                    let active = match at {
                        Some(i) if i < active => active - 1,
                        _ => active,
                    };
                    (!tabs.is_empty()).then(|| Node::Pane {
                        id,
                        active: active.min(tabs.len() - 1),
                        tabs,
                    })
                }
                Node::Split {
                    vertical,
                    ratio,
                    children,
                } => {
                    let [a, b] = *children;
                    match (remove(a, surface), remove(b, surface)) {
                        (Some(a), Some(b)) => Some(Node::Split {
                            vertical,
                            ratio,
                            children: Box::new([a, b]),
                        }),
                        (Some(x), None) | (None, Some(x)) => Some(x),
                        (None, None) => None,
                    }
                }
            }
        }
        let m = &self.state.model;
        let Some(wi) = m
            .workspaces
            .iter()
            .position(|w| w.layout.tabs().iter().any(|t| t.surface == surface))
        else {
            return;
        };
        let mut w = m.workspaces[wi].clone();
        let event = match remove(w.layout.clone(), surface) {
            Some(layout) => {
                w.layout = layout;
                Event::Workspace {
                    index: wi,
                    workspace: Box::new(w),
                }
            }
            None => Event::Removed { id: w.id },
        };
        self.change(vec![event]);
    }

    /// Terminals that ended while no app was attached: their tabs go, as
    /// the app would have closed them.
    pub(crate) fn drop_ended(&mut self, ended: &[String]) {
        if self.app.is_some() || ended.is_empty() {
            return;
        }
        let gone: Vec<u64> = self
            .state
            .model
            .workspaces
            .iter()
            .flat_map(|w| w.layout.tabs())
            .filter(|t| t.held.as_ref().is_some_and(|h| ended.contains(h)))
            .map(|t| t.surface)
            .collect();
        for s in gone {
            self.drop_tab(s);
        }
    }
}
