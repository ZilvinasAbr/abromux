//! Workspace model: each workspace owns a tree of split panes; each pane
//! holds tabs ("surfaces") that are either terminals or browsers.

use crate::{agent::Kind, browser::BrowserView, paths::tilde, terminal::TerminalView};
use abromux_plugin::TabHandle;
use gpui::{App, Axis, Entity, EntityId, Focusable, Window};

#[derive(Clone)]
pub enum Surface {
    Terminal(Entity<TerminalView>),
    Browser(Entity<BrowserView>),
    /// A plugin's tab (src/plugins.rs).
    Plugin(TabHandle),
}

impl Surface {
    pub fn entity_id(&self) -> EntityId {
        match self {
            Surface::Terminal(t) => t.entity_id(),
            Surface::Browser(b) => b.entity_id(),
            Surface::Plugin(p) => p.entity_id(),
        }
    }

    /// A terminal running a coding agent shows the agent's logo.
    pub fn icon(&self, cx: &App) -> &'static str {
        match self {
            Surface::Terminal(t) if let Some(app) = &t.read(cx).app => app.icon(),
            Surface::Terminal(t) => match t.read(cx).agent.as_ref() {
                Some(a) if a.alive() => match Kind::parse(&a.kind) {
                    Some(Kind::Claude) => "claude",
                    Some(Kind::Codex) => "codex",
                    Some(_) => "bot",
                    None => "terminal",
                },
                _ => "terminal",
            },
            Surface::Browser(b) if b.read(cx).markdown => "markdown",
            Surface::Browser(b) if b.read(cx).chat.is_some() => "claude",
            Surface::Browser(b) if b.read(cx).vscode.is_some() => "pencil",
            Surface::Browser(_) => "globe",
            Surface::Plugin(p) => p.icon(cx),
        }
    }

    /// Claude Code is working in it; its logo turns.
    pub fn claude_running(&self, cx: &App) -> bool {
        match self {
            Surface::Terminal(t) => t.read(cx).claude_running(),
            Surface::Browser(b) => b
                .read(cx)
                .chat
                .as_ref()
                .is_some_and(|c| c.state == crate::claude_chat::State::Running),
            Surface::Plugin(_) => false,
        }
    }

    pub fn title(&self, cx: &App) -> String {
        if let Some(t) = self.custom_title(cx) {
            return t;
        }
        match self {
            Surface::Terminal(t) => {
                let t = t.read(cx);
                if let Some(app) = &t.app {
                    return app.title();
                }
                if !t.shown_title().is_empty() {
                    t.shown_title().to_string()
                } else {
                    tilde(&t.cwd)
                }
            }
            Surface::Browser(b) => {
                let b = b.read(cx);
                if let Some(chat) = &b.chat {
                    return chat.topic.clone().unwrap_or_else(|| "Claude".into());
                }
                if !b.title.is_empty() {
                    b.title.clone()
                } else if let Some(name) = crate::markdown::title_of(&b.url) {
                    name
                } else if !b.url.is_empty() {
                    b.url.clone()
                } else {
                    "New Tab".into()
                }
            }
            Surface::Plugin(p) => p.title(cx),
        }
    }

    /// The name the tab was given (`rename-tab`), if any.
    pub fn custom_title(&self, cx: &App) -> Option<String> {
        match self {
            Surface::Terminal(t) => t.read(cx).custom_title.clone(),
            Surface::Browser(b) => b.read(cx).custom_title.clone(),
            Surface::Plugin(p) => p.custom_title(),
        }
    }

    /// Name the tab, or with None go back to the program's or page's title.
    pub fn set_custom_title(&self, title: Option<String>, cx: &mut App) {
        let title = title
            .map(|t| t.replace(['\n', '\r'], " ").trim().to_string())
            .filter(|t| !t.is_empty());
        match self {
            Surface::Terminal(t) => t.update(cx, |t, cx| {
                t.custom_title = title;
                cx.notify();
            }),
            Surface::Browser(b) => b.update(cx, |b, cx| {
                b.custom_title = title;
                cx.notify();
            }),
            Surface::Plugin(p) => p.set_custom_title(title, cx),
        }
    }

    /// A browser tab: the built-in one, or a terminal running `terminal-browser`.
    pub fn is_browser(&self, cx: &App) -> bool {
        match self {
            Surface::Terminal(t) => t
                .read(cx)
                .app
                .as_ref()
                .is_some_and(|a| a.page_url().is_some()),
            Surface::Browser(_) => true,
            Surface::Plugin(_) => false,
        }
    }

    /// A tab of plugin `id`.
    pub fn is_plugin(&self, id: &str) -> bool {
        matches!(self, Surface::Plugin(t) if t.plugin() == id)
    }

    pub fn cwd(&self, cx: &App) -> Option<String> {
        match self {
            Surface::Terminal(t) => Some(t.read(cx).cwd.clone()),
            Surface::Browser(b) => b
                .read(cx)
                .chat
                .as_ref()
                .map(|c| c.cwd.to_string_lossy().into_owned()),
            Surface::Plugin(_) => None,
        }
    }

    /// A terminal running on another machine: its folder is that one's.
    pub fn is_remote(&self, cx: &App) -> bool {
        matches!(self, Surface::Terminal(t) if t.read(cx).host.is_some())
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Surface::Terminal(t) => {
                abromux_platform::window::focus_gpui(window);
                window.focus(&t.focus_handle(cx));
            }
            Surface::Browser(b) => BrowserView::focus_address(b, window, cx),
            Surface::Plugin(p) => {
                abromux_platform::window::focus_gpui(window);
                window.focus(&p.focus_handle(cx));
            }
        }
    }
}

pub struct Pane {
    pub id: usize,
    pub tabs: Vec<Surface>,
    pub active: usize,
}

impl Pane {
    pub fn active_surface(&self) -> Option<&Surface> {
        self.tabs.get(self.active)
    }
}

pub enum Node {
    Leaf(Pane),
    Split {
        id: usize,
        axis: Axis,
        ratio: f32,
        children: Box<[Node; 2]>,
    },
}

/// A tree's panes in order, walked as they're asked for.
pub struct Panes<'a>(Vec<&'a Node>);

impl<'a> Iterator for Panes<'a> {
    type Item = &'a Pane;

    fn next(&mut self) -> Option<&'a Pane> {
        loop {
            match self.0.pop()? {
                Node::Leaf(p) => return Some(p),
                Node::Split { children, .. } => {
                    let [a, b] = &**children;
                    self.0.extend([b, a]);
                }
            }
        }
    }
}

impl Node {
    pub fn panes(&self) -> Panes<'_> {
        Panes(vec![self])
    }

    fn into_panes(self, out: &mut Vec<Pane>) {
        match self {
            Node::Leaf(p) => out.push(p),
            Node::Split { children, .. } => {
                let [a, b] = *children;
                a.into_panes(out);
                b.into_panes(out);
            }
        }
    }

    /// Whether pane `id` is in this tree.
    pub fn has_pane(&self, id: usize) -> bool {
        self.panes().any(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: usize) -> Option<&mut Pane> {
        match self {
            Node::Leaf(p) => (p.id == id).then_some(p),
            Node::Split { children, .. } => children.iter_mut().find_map(|c| c.pane_mut(id)),
        }
    }

    pub fn split_mut(&mut self, id: usize) -> Option<&mut f32> {
        match self {
            Node::Leaf(_) => None,
            Node::Split {
                id: sid,
                ratio,
                children,
                ..
            } => {
                if *sid == id {
                    Some(ratio)
                } else {
                    children.iter_mut().find_map(|c| c.split_mut(id))
                }
            }
        }
    }

    /// Replace pane `target` with a split of [target, new] ([new, target]
    /// with `before`, i.e. a left/up split).
    pub fn split(
        &mut self,
        target: usize,
        axis: Axis,
        before: bool,
        new: Pane,
        split_id: usize,
    ) -> Result<(), Pane> {
        match self {
            Node::Leaf(p) if p.id == target => {
                let old = std::mem::replace(self, Node::Leaf(dummy()));
                let children = if before {
                    [Node::Leaf(new), old]
                } else {
                    [old, Node::Leaf(new)]
                };
                *self = Node::Split {
                    id: split_id,
                    axis,
                    ratio: 0.5,
                    children: Box::new(children),
                };
                Ok(())
            }
            Node::Leaf(_) => Err(new),
            Node::Split { children, .. } => {
                let [a, b] = &mut **children;
                match a.split(target, axis, before, new, split_id) {
                    Ok(()) => Ok(()),
                    Err(new) => b.split(target, axis, before, new, split_id),
                }
            }
        }
    }

    /// Remove pane `target`, collapsing its parent split. Returns false if
    /// the target is the root leaf (caller decides what to do).
    pub fn remove(&mut self, target: usize) -> bool {
        let Node::Split { children, .. } = self else {
            return false;
        };
        let hit = children
            .iter()
            .position(|c| matches!(c, Node::Leaf(p) if p.id == target));
        if let Some(i) = hit {
            let [a, b] = *std::mem::replace(
                children,
                Box::new([Node::Leaf(dummy()), Node::Leaf(dummy())]),
            );
            *self = if i == 0 { b } else { a };
            return true;
        }
        children.iter_mut().any(|c| c.remove(target))
    }

    /// Put `new` beside the whole tree on side `dir`: a full-width (or
    /// full-height) split.
    pub fn wrap(&mut self, dir: Dir, new: Pane, split_id: usize) {
        let old = std::mem::replace(self, Node::Leaf(dummy()));
        let before = matches!(dir, Dir::Left | Dir::Up);
        let children = if before {
            [Node::Leaf(new), old]
        } else {
            [old, Node::Leaf(new)]
        };
        *self = Node::Split {
            id: split_id,
            axis: dir.axis(),
            ratio: 0.5,
            children: Box::new(children),
        };
    }

    /// The innermost split along `axis` that holds pane `pane`: the one
    /// whose divider a resize of that pane along `axis` moves.
    pub fn split_along(&self, pane: usize, axis: Axis) -> Option<usize> {
        let Node::Split {
            id,
            axis: a,
            children,
            ..
        } = self
        else {
            return None;
        };
        let child = children.iter().find(|c| c.panes().any(|p| p.id == pane))?;
        child
            .split_along(pane, axis)
            .or((*a == axis).then_some(*id))
    }

    /// Each pane's rect `[x0, y0, x1, y1]` inside `r`, from the split ratios.
    fn layout(&self, r: [f32; 4], out: &mut Vec<(usize, [f32; 4])>) {
        match self {
            Node::Leaf(p) => out.push((p.id, r)),
            Node::Split {
                axis,
                ratio,
                children,
                ..
            } => {
                let [x0, y0, x1, y1] = r;
                let (a, b) = if *axis == Axis::Horizontal {
                    let x = x0 + (x1 - x0) * ratio;
                    ([x0, y0, x, y1], [x, y0, x1, y1])
                } else {
                    let y = y0 + (y1 - y0) * ratio;
                    ([x0, y0, x1, y], [x0, y, x1, y1])
                };
                children[0].layout(a, out);
                children[1].layout(b, out);
            }
        }
    }

    /// The pane next to `from` in direction `dir`: the nearest one past that
    /// edge that overlaps it on the other axis, preferring the most overlap.
    pub fn neighbor(&self, from: usize, dir: Dir) -> Option<usize> {
        const EPS: f32 = 1e-4;
        let mut rects = vec![];
        self.layout([0., 0., 1., 1.], &mut rects);
        let &(_, c) = rects.iter().find(|(id, _)| *id == from)?;
        let span = |a0: f32, a1: f32, b0: f32, b1: f32| a1.min(b1) - a0.max(b0);
        let mut hits: Vec<(usize, f32, f32)> = rects
            .iter()
            .filter(|(id, _)| *id != from)
            .map(|&(id, r)| {
                let (gap, overlap) = match dir {
                    Dir::Left => (c[0] - r[2], span(c[1], c[3], r[1], r[3])),
                    Dir::Right => (r[0] - c[2], span(c[1], c[3], r[1], r[3])),
                    Dir::Up => (c[1] - r[3], span(c[0], c[2], r[0], r[2])),
                    Dir::Down => (r[1] - c[3], span(c[0], c[2], r[0], r[2])),
                };
                (id, gap, overlap)
            })
            .filter(|&(_, gap, overlap)| gap > -EPS && overlap > EPS)
            .collect();
        hits.sort_by(|a, b| {
            if (a.1 - b.1).abs() > EPS {
                a.1.total_cmp(&b.1)
            } else {
                b.2.total_cmp(&a.2)
            }
        });
        hits.first().map(|h| h.0)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn axis(self) -> Axis {
        match self {
            Dir::Left | Dir::Right => Axis::Horizontal,
            Dir::Up | Dir::Down => Axis::Vertical,
        }
    }
}

/// Where a dragged tab lands.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TabDrop {
    /// Into pane `pane`'s tabs at `index` (past the end appends).
    Tabs { pane: usize, index: usize },
    /// A new pane split off pane `pane` on side `dir`.
    Split { pane: usize, dir: Dir },
    /// A new pane beside the whole workspace on side `dir`.
    Edge(Dir),
}

fn dummy() -> Pane {
    Pane {
        id: usize::MAX,
        tabs: vec![],
        active: 0,
    }
}

pub struct Workspace {
    pub id: usize,
    pub custom_name: Option<String>,
    /// A name `automation.workspaceAutoNaming` made from its agent's
    /// first prompt; `custom_name` wins over it.
    pub auto_title: Option<String>,
    /// The terminal (its surface ref) of the first agent to run here: only
    /// it names the workspace, so later agents leave the name alone.
    pub name_surface: Option<usize>,
    /// Shown under the name (⌥⌘E, `workspace-action set-description`).
    pub description: Option<String>,
    /// `#rrggbb`, from cmux's palette or any.
    pub color: Option<u32>,
    /// The id of the [`Group`] it's in. A group's workspaces sit together
    /// in the sidebar; [`tidy_groups`] keeps them so.
    pub group: Option<usize>,
    /// Its place among the workspaces and groups beside it: lower is higher
    /// up. [`tidy_groups`] numbers them.
    pub rank: i64,
    /// Its folder, if it was made with one (`workspace.create`'s `folder`,
    /// as the workspace folders script does): `$ABROMUX_WORKSPACE_DIR` in its
    /// terminals, and where files and repos are looked for first.
    pub home: Option<std::path::PathBuf>,
    /// Environment variables its new terminals get (`workspace.create`'s
    /// `env`).
    pub env: std::collections::BTreeMap<String, String>,
    /// The server on another machine its new terminals start on
    /// (`ssh://host`, `abromux new-workspace --host`); None for this one.
    pub host: Option<String>,
    /// Single-repo git worktree metadata (⇧⌘N).
    pub worktree: Option<abromux_core::session::WorktreeState>,
    /// Explicit Jira ticket override (`Some("")` = explicitly unlinked, `None` = auto).
    pub jira_key: Option<String>,
    /// Explicit GitLab MR override (`Some("group/proj!12")`, `Some("")` = unlinked, `None` = auto).
    pub mr_key: Option<String>,
    /// The shown window tab's split tree. Each workspace has window tabs
    /// (as Ghostty's): one is shown, in `root`/`focused_pane`/`zoom`; the
    /// others wait in `win_tabs`, whose slot `active_tab` is None.
    pub root: Node,
    pub focused_pane: usize,
    /// The pane filling the workspace (⌘⇧↩), hiding the others. Only holds
    /// while that pane keeps focus; see [`zoomed`](Self::zoomed).
    pub zoom: Option<usize>,
    /// Every window tab in order; the shown one's slot is None.
    pub win_tabs: Vec<Option<WinTab>>,
    pub active_tab: usize,
    /// Sidebar pills from `set-status` and agent hooks, in the order first set.
    pub status: Vec<Status>,
    pub progress: Option<Progress>,
    /// `abromux log` entries, oldest first; the sidebar shows the newest.
    pub log: Vec<LogEntry>,
    /// Its pinned tabs, in the sidebar's order: in the layout or in
    /// `hidden`. Closing one (⌘W) hides it rather than closing it.
    pub pinned: Vec<EntityId>,
    /// Pinned tabs closed with ⌘W: out of the layout, still running.
    pub hidden: Vec<Hidden>,
    /// The pane focused before this one, for `last-pane`, and the one
    /// `track_focus` last saw.
    prev_pane: Option<usize>,
    seen_pane: usize,
}

/// A window tab not shown: its split tree, kept as it was.
pub struct WinTab {
    pub root: Node,
    pub focused_pane: usize,
    pub zoom: Option<usize>,
}

/// A pinned tab taken out of the layout. Its terminal, page or plugin
/// keeps running; showing it puts it back in `pane` at `index`, or in
/// another pane if that one has closed since.
pub struct Hidden {
    pub surface: Surface,
    pub pane: usize,
    pub index: usize,
}

pub type Status = abromux_core::status::Status<EntityId>;
pub use abromux_core::status::{LogEntry, LogLevel, Progress};

/// A workspace or group colour: `#rgb` or `#rrggbb` (the `#` is optional).
pub use abromux_core::color::parse_rgb as parse_color;

impl Workspace {
    /// Its panes, in layout order. Callers go through these rather than
    /// walking `root`, which is for code that changes the layout itself.
    /// Every window tab's, shown one or not.
    pub fn panes(&self) -> Panes<'_> {
        let mut stack: Vec<&Node> = Vec::new();
        for (i, t) in self.win_tabs.iter().enumerate().rev() {
            match t {
                Some(t) => stack.push(&t.root),
                None if i == self.active_tab => stack.push(&self.root),
                None => {}
            }
        }
        if stack.is_empty() {
            stack.push(&self.root);
        }
        Panes(stack)
    }

    /// The shown window tab's panes.
    pub fn shown_panes(&self) -> Panes<'_> {
        self.root.panes()
    }

    pub fn tab_count(&self) -> usize {
        self.win_tabs.len().max(1)
    }

    /// The window tab holding pane `id`.
    pub fn tab_of_pane(&self, id: usize) -> Option<usize> {
        if self.root.has_pane(id) {
            return Some(self.active_tab);
        }
        self.win_tabs
            .iter()
            .position(|t| t.as_ref().is_some_and(|t| t.root.has_pane(id)))
    }

    /// Show window tab `i`.
    pub fn activate_tab(&mut self, i: usize) -> bool {
        if i == self.active_tab || i >= self.win_tabs.len() {
            return false;
        }
        let t = self.win_tabs[i].take().expect("inactive tab is stored");
        let old = WinTab {
            root: std::mem::replace(&mut self.root, t.root),
            focused_pane: std::mem::replace(&mut self.focused_pane, t.focused_pane),
            zoom: std::mem::replace(&mut self.zoom, t.zoom),
        };
        self.win_tabs[self.active_tab] = Some(old);
        self.active_tab = i;
        true
    }

    /// Add a window tab after the shown one, holding `pane`, and show it.
    pub fn new_tab(&mut self, pane: Pane) {
        let focused = pane.id;
        if self.win_tabs.is_empty() {
            self.win_tabs.push(None);
            self.active_tab = 0;
        }
        let at = self.active_tab + 1;
        self.win_tabs.insert(
            at,
            Some(WinTab {
                root: Node::Leaf(pane),
                focused_pane: focused,
                zoom: None,
            }),
        );
        self.activate_tab(at);
    }

    /// Move window tab `from` to slot `to`, keeping the active tab selected.
    pub fn move_win_tab(&mut self, from: usize, to: usize) -> bool {
        let n = self.win_tabs.len();
        if from >= n || to >= n || from == to {
            return false;
        }
        let tab = self.win_tabs.remove(from);
        self.win_tabs.insert(to, tab);
        self.active_tab = if self.active_tab == from {
            to
        } else if from < self.active_tab && self.active_tab <= to {
            self.active_tab - 1
        } else if to <= self.active_tab && self.active_tab < from {
            self.active_tab + 1
        } else {
            self.active_tab
        };
        true
    }

    /// Split `pane_id` in whichever window tab holds it.
    pub fn split_pane_node(
        &mut self,
        pane_id: usize,
        axis: Axis,
        before: bool,
        pane: Pane,
        split_id: usize,
    ) -> Result<(), Pane> {
        if self.root.has_pane(pane_id) {
            return self.root.split(pane_id, axis, before, pane, split_id);
        }
        let Some(i) = self.tab_of_pane(pane_id) else {
            return Err(pane);
        };
        self.win_tabs[i]
            .as_mut()
            .unwrap()
            .root
            .split(pane_id, axis, before, pane, split_id)
    }

    /// The panes of window tab `i`.
    pub fn tab_root(&self, i: usize) -> Option<&Node> {
        if i == self.active_tab {
            return Some(&self.root);
        }
        self.win_tabs.get(i)?.as_ref().map(|t| &t.root)
    }

    /// The focused pane of window tab `i`.
    pub fn tab_focused_pane(&self, i: usize) -> Option<usize> {
        if i == self.active_tab {
            return Some(self.focused_pane);
        }
        self.win_tabs.get(i)?.as_ref().map(|t| t.focused_pane)
    }

    /// Drop window tab `i`, which has to be empty or about to be: shows its
    /// neighbor if it was shown. False if it's the only one.
    fn drop_tab(&mut self, i: usize) -> bool {
        if self.win_tabs.len() < 2 {
            return false;
        }
        if i == self.active_tab {
            let next = if i + 1 < self.win_tabs.len() {
                i + 1
            } else {
                i - 1
            };
            self.activate_tab(next);
        }
        self.win_tabs.remove(i);
        if self.active_tab > i {
            self.active_tab -= 1;
        }
        true
    }

    /// Show the window tab of the focused pane, if focus moved to another.
    pub fn reveal_focus(&mut self) {
        if self.root.has_pane(self.focused_pane) {
            return;
        }
        let want = self.focused_pane;
        if let Some(i) = self.tab_of_pane(want) {
            // The tab left keeps the pane it had focused.
            self.focused_pane = if self.root.has_pane(self.seen_pane) {
                self.seen_pane
            } else {
                self.root.panes().next().map_or(0, |p| p.id)
            };
            self.activate_tab(i);
            self.focused_pane = want;
        }
    }

    /// Collapse all window tabs into the active tab's split tree
    /// (`panesInTabs` -> `tabsInPanes`).
    ///
    /// Keeps the active window tab's splits and `focused_pane` intact, folding
    /// each inactive tab's panes into the matching pane slot (or
    /// `focused_pane` for single-pane tabs and overflow panes).
    pub fn collapse_win_tabs(&mut self) {
        if self.win_tabs.len() <= 1 {
            return;
        }
        let targets: Vec<usize> = self.root.panes().map(|p| p.id).collect();
        let active_tab = self.active_tab;
        let win_tabs = std::mem::replace(&mut self.win_tabs, vec![None]);
        let mut inactive = Vec::new();
        let mut id_map = Vec::new();
        for (i, slot) in win_tabs.into_iter().enumerate() {
            let Some(t) = slot else { continue };
            let mut panes = Vec::new();
            t.root.into_panes(&mut panes);
            let single = panes.len() == 1;
            let mut entries = Vec::with_capacity(panes.len());
            for (slot_idx, p) in panes.into_iter().enumerate() {
                let dest = if single {
                    self.focused_pane
                } else {
                    targets.get(slot_idx).copied().unwrap_or(self.focused_pane)
                };
                id_map.push((p.id, dest));
                entries.push((dest, p.tabs));
            }
            inactive.push((i < active_tab, entries));
        }

        let mut folded = fold_slot_tabs(&targets, inactive);
        for dest_id in targets {
            let Some((pre, post)) = folded.remove(&dest_id) else {
                continue;
            };
            if let Some(dest) = self.root.pane_mut(dest_id) {
                let pre_len = pre.len();
                if pre_len > 0 {
                    let mut combined = pre;
                    combined.append(&mut dest.tabs);
                    dest.tabs = combined;
                    if !dest.tabs.is_empty() {
                        dest.active = (dest.active + pre_len).min(dest.tabs.len() - 1);
                    }
                }
                dest.tabs.extend(post);
            }
        }
        for h in &mut self.hidden {
            if let Some(&(_, dest)) = id_map.iter().find(|&&(from, _)| from == h.pane) {
                h.pane = dest;
            }
        }
        self.active_tab = 0;
        self.seen_pane = self.focused_pane;
        if self.prev_pane.is_some_and(|p| !self.root.has_pane(p)) {
            self.prev_pane = None;
        }
    }

    /// Unpack an unsplit multi-tab workspace into top-level window tabs
    /// (`tabsInPanes` -> `panesInTabs`). Workspaces that already have splits
    /// keep their pane stacks untouched.
    pub fn unpack_to_win_tabs(&mut self, mut next_pane: impl FnMut() -> usize) {
        if self.win_tabs.len() > 1 {
            return;
        }
        let Node::Leaf(pane) = &mut self.root else {
            return;
        };
        if pane.tabs.len() <= 1 {
            return;
        }
        let keep_id = pane.id;
        let tabs = std::mem::take(&mut pane.tabs);
        let (active, active_item, rest) = unpack_tab_items(tabs, pane.active);
        pane.tabs = vec![active_item];
        pane.active = 0;

        let mut rest = rest.into_iter();
        let total = 1 + rest.len();
        let mut win_tabs = Vec::with_capacity(total);
        for i in 0..total {
            if i == active {
                win_tabs.push(None);
            } else {
                let item = rest.next().expect("matching count");
                let id = next_pane();
                win_tabs.push(Some(WinTab {
                    root: Node::Leaf(Pane {
                        id,
                        tabs: vec![item],
                        active: 0,
                    }),
                    focused_pane: id,
                    zoom: None,
                }));
            }
        }
        self.win_tabs = win_tabs;
        self.active_tab = active;
        self.focused_pane = keep_id;
        self.seen_pane = keep_id;
        self.prev_pane = None;
        self.zoom = None;
    }

    /// Every tab of every pane.
    pub fn surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.panes().flat_map(|p| p.tabs.iter())
    }

    pub fn pane(&self, id: usize) -> Option<&Pane> {
        self.panes().find(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: usize) -> Option<&mut Pane> {
        if self.root.has_pane(id) {
            return self.root.pane_mut(id);
        }
        self.win_tabs
            .iter_mut()
            .flatten()
            .find_map(|t| t.root.pane_mut(id))
    }

    pub fn new(id: usize, custom_name: Option<String>, root: Node, focused_pane: usize) -> Self {
        Self {
            id,
            custom_name,
            auto_title: None,
            name_surface: None,
            description: None,
            color: None,
            group: None,
            rank: i64::MAX,
            home: None,
            env: Default::default(),
            host: None,
            worktree: None,
            jira_key: None,
            mr_key: None,
            root,
            focused_pane,
            zoom: None,
            win_tabs: vec![None],
            active_tab: 0,
            status: vec![],
            progress: None,
            log: vec![],
            pinned: vec![],
            hidden: vec![],
            prev_pane: None,
            seen_pane: focused_pane,
        }
    }

    /// Notice a change of `focused_pane` since the last call. Focus moves in
    /// many places; this runs on every render, which follows each of them.
    pub fn track_focus(&mut self) {
        self.reveal_focus();
        if self.seen_pane != self.focused_pane {
            self.prev_pane = Some(std::mem::replace(&mut self.seen_pane, self.focused_pane));
        }
    }

    /// The previously focused pane, if it's still open (tmux's `last-pane`).
    pub fn last_pane(&mut self) -> Option<usize> {
        self.track_focus();
        let prev = self.prev_pane?;
        self.panes().any(|p| p.id == prev).then_some(prev)
    }

    /// Swap pane `id`'s tabs with those of the pane next to it in `dir`, as
    /// tmux's `swap-pane`. The swapped pane keeps focus, so focus moves to
    /// where it went. False if there's no pane that way.
    pub fn swap_pane(&mut self, id: usize, dir: Dir) -> bool {
        let Some(other) = self.root.neighbor(id, dir) else {
            return false;
        };
        let take = |root: &mut Node, id| {
            let p = root.pane_mut(id).expect("pane exists");
            (std::mem::take(&mut p.tabs), p.active)
        };
        let (a, b) = (take(&mut self.root, id), take(&mut self.root, other));
        for (target, (tabs, active)) in [(id, b), (other, a)] {
            let p = self.root.pane_mut(target).expect("pane exists");
            (p.tabs, p.active) = (tabs, active);
        }
        if self.focused_pane == id {
            self.focused_pane = other;
        }
        self.zoom = None;
        true
    }

    pub fn focused(&self) -> Option<&Pane> {
        self.panes().find(|p| p.id == self.focused_pane)
    }

    /// The zoomed pane, if zoom still applies: it is the focused pane and
    /// there is more than one. Clears a zoom that no longer does, so focusing
    /// another pane (or splitting, which focuses the new one) ends it.
    pub fn zoomed(&mut self) -> Option<usize> {
        let multi = matches!(self.root, Node::Split { .. });
        if self.zoom != Some(self.focused_pane) || !multi {
            self.zoom = None;
        }
        self.zoom
    }

    /// Zoom the focused pane, or unzoom. False when there's nothing to zoom.
    pub fn toggle_zoom(&mut self) -> bool {
        if self.zoomed().is_some() {
            self.zoom = None;
        } else if matches!(self.root, Node::Split { .. }) {
            self.zoom = Some(self.focused_pane);
        } else {
            return false;
        }
        true
    }

    /// Whether pane `id` is on screen: every pane is, unless another is zoomed.
    pub fn shows(&self, id: usize) -> bool {
        self.root.has_pane(id) && self.zoom.is_none_or(|z| z == id)
    }

    pub fn focused_surface(&self) -> Option<&Surface> {
        self.focused().and_then(|p| p.active_surface())
    }

    /// Tab `id` is in the layout (not hidden).
    pub fn contains(&self, id: EntityId) -> bool {
        self.panes()
            .any(|p| p.tabs.iter().any(|s| s.entity_id() == id))
    }

    /// Tab `id` is this workspace's, in the layout or hidden.
    pub fn owns(&self, id: EntityId) -> bool {
        self.contains(id) || self.hidden_index(id).is_some()
    }

    pub fn is_pinned(&self, id: EntityId) -> bool {
        self.pinned.contains(&id)
    }

    /// Where hidden tab `id` is in `hidden`.
    pub fn hidden_index(&self, id: EntityId) -> Option<usize> {
        self.hidden.iter().position(|h| h.surface.entity_id() == id)
    }

    /// Every tab, hidden ones too: in the layout's order, then the hidden.
    pub fn all_surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.surfaces()
            .chain(self.hidden.iter().map(|h| &h.surface))
    }

    /// The pinned tabs, in order: each with whether it's hidden.
    pub fn pinned_surfaces(&self) -> Vec<(Surface, bool)> {
        self.pinned
            .iter()
            .filter_map(|&id| {
                if let Some(h) = self.hidden.iter().find(|h| h.surface.entity_id() == id) {
                    return Some((h.surface.clone(), true));
                }
                self.surfaces()
                    .find(|s| s.entity_id() == id)
                    .map(|s| (s.clone(), false))
            })
            .collect()
    }

    /// Pin tab `id` (in the layout or hidden); false if it already is.
    pub fn pin(&mut self, id: EntityId) -> bool {
        if self.pinned.contains(&id) {
            return false;
        }
        self.pinned.push(id);
        true
    }

    /// Pane, index and pane tab count of tab `id`.
    fn find_tab(&self, id: EntityId) -> Option<(usize, usize, usize)> {
        self.panes().find_map(|p| {
            p.tabs
                .iter()
                .position(|s| s.entity_id() == id)
                .map(|i| (p.id, i, p.tabs.len()))
        })
    }

    /// Whether moving tab `id` to `to` would change anything.
    pub fn accepts(&self, id: EntityId, to: TabDrop) -> bool {
        let Some((from, _, count)) = self.find_tab(id) else {
            return false;
        };
        let alone = count == 1;
        let has = |pane| self.panes().any(|p| p.id == pane);
        match to {
            // A pane's only tab can't be split off it or reordered within it.
            TabDrop::Tabs { pane, .. } => has(pane) && !(pane == from && alone),
            TabDrop::Split { pane, .. } => has(pane) && !(pane == from && alone),
            // Nor can a one-pane workspace's only tab move to an edge.
            TabDrop::Edge(_) => {
                !(alone && matches!(self.root, Node::Leaf(_)) && self.root.has_pane(from))
            }
        }
    }

    /// Move tab `id` to `to`, closing the pane it leaves if that empties it.
    /// A new pane, if one is made, gets id `new_pane` under split `split_id`.
    /// Focuses the tab where it lands; false (and no change) unless
    /// [`accepts`](Self::accepts).
    pub fn move_tab(
        &mut self,
        id: EntityId,
        to: TabDrop,
        new_pane: usize,
        split_id: usize,
    ) -> bool {
        if !self.accepts(id, to) {
            return false;
        }
        let (from, idx, count) = self.find_tab(id).unwrap();
        let alone = count == 1;

        let src = self.pane_mut(from).unwrap();
        let surface = src.tabs.remove(idx);
        if src.active > idx || src.active >= src.tabs.len() {
            src.active = src.active.saturating_sub(1);
        }
        let dest = match to {
            TabDrop::Tabs { pane, index } => {
                let p = self.pane_mut(pane).unwrap();
                // The tab's own removal shifts later slots in its pane.
                let at = if pane == from && index > idx {
                    index - 1
                } else {
                    index
                }
                .min(p.tabs.len());
                p.tabs.insert(at, surface);
                p.active = at;
                pane
            }
            TabDrop::Split { pane, dir } => {
                let new = Pane {
                    id: new_pane,
                    tabs: vec![surface],
                    active: 0,
                };
                let before = matches!(dir, Dir::Left | Dir::Up);
                assert!(
                    self.split_pane_node(pane, dir.axis(), before, new, split_id)
                        .is_ok(),
                    "pane checked above"
                );
                new_pane
            }
            TabDrop::Edge(dir) => {
                self.root.wrap(
                    dir,
                    Pane {
                        id: new_pane,
                        tabs: vec![surface],
                        active: 0,
                    },
                    split_id,
                );
                new_pane
            }
        };
        if alone {
            self.remove_pane(from);
        }
        self.focused_pane = dest;
        true
    }

    /// Close pane `pane`, collapsing its split. If it had focus, the pane
    /// before it (in order) takes focus, or the new first pane if it was
    /// first. False, and no change, if it's the root leaf.
    pub fn remove_pane(&mut self, pane: usize) -> bool {
        // In a window tab not shown: close that tab if it was its last pane.
        if !self.root.has_pane(pane) {
            let Some(i) = self.tab_of_pane(pane) else {
                return false;
            };
            let t = self.win_tabs[i].as_mut().unwrap();
            if !t.root.remove(pane) {
                return self.drop_tab(i);
            }
            if t.zoom == Some(pane) || matches!(t.root, Node::Leaf(_)) {
                t.zoom = None;
            }
            if t.focused_pane == pane {
                t.focused_pane = t.root.panes().next().unwrap().id;
            }
            return true;
        }
        let order: Vec<usize> = self.root.panes().map(|p| p.id).collect();
        if !self.root.remove(pane) {
            // The shown tab's last pane: close the tab, if there's another.
            // `drop_tab` swaps in the neighbor tab's `zoom`.
            return self.drop_tab(self.active_tab);
        }
        if self.zoom == Some(pane) || matches!(self.root, Node::Leaf(_)) {
            self.zoom = None;
        }
        if self.focused_pane == pane {
            let at = order.iter().position(|&id| id == pane).unwrap_or(0);
            self.focused_pane = match at.checked_sub(1) {
                Some(prev) => order[prev],
                None => self.root.panes().next().unwrap().id,
            };
        }
        true
    }

    /// Pane id, index and the pane's tab count for tab `id`.
    pub fn tab_position(&self, id: EntityId) -> Option<(usize, usize, usize)> {
        self.find_tab(id)
    }

    /// Take tab `id` out, for another workspace. A pane it leaves empty
    /// closes; if it was the workspace's last tab the root pane is left
    /// empty, and the second value is true: the caller closes the workspace.
    pub fn detach_tab(&mut self, id: EntityId) -> Option<(Surface, bool)> {
        let (from, idx, count) = self.find_tab(id)?;
        let src = self.pane_mut(from)?;
        let surface = src.tabs.remove(idx);
        if src.active > idx || src.active >= src.tabs.len() {
            src.active = src.active.saturating_sub(1);
        }
        if count > 1 {
            return Some((surface, false));
        }
        if !self.remove_pane(from) {
            return Some((surface, true));
        }
        Some((surface, false))
    }

    /// Put `surface` in pane `pane` at `index` (past the end appends), as
    /// its active tab. Hands it back if there's no such pane.
    pub fn insert_tab(
        &mut self,
        pane: usize,
        index: usize,
        surface: Surface,
    ) -> Result<(), Surface> {
        let Some(p) = self.pane_mut(pane) else {
            return Err(surface);
        };
        let at = index.min(p.tabs.len());
        p.tabs.insert(at, surface);
        p.active = at;
        Ok(())
    }

    /// cwd of the focused terminal, or of any terminal in the workspace.
    pub fn cwd(&self, cx: &App) -> Option<String> {
        self.focused_surface()
            .and_then(|s| s.cwd(cx))
            .or_else(|| self.surfaces().find_map(|s| s.cwd(cx)))
    }

    /// Claude Code is working in one of its terminals.
    pub fn claude_running(&self, cx: &App) -> bool {
        self.surfaces().any(|s| s.claude_running(cx))
    }

    pub fn name(&self, cx: &App) -> String {
        match self.custom_name.as_ref().or(self.auto_title.as_ref()) {
            Some(n) => n.clone(),
            None => self.auto_name(cx),
        }
    }

    /// Name when not renamed: the title a program (e.g. an agent) set on the
    /// focused terminal, or any terminal, else the cwd's folder name.
    /// Its folder when that's on this machine: not for a workspace on
    /// another machine, or whose focused tab is (a path there may not
    /// exist here, and looking it up can be slow: macOS's `/home` is an
    /// automount point).
    pub fn local_cwd(&self, cx: &App) -> Option<String> {
        if self.host.is_some() || self.focused_surface().is_some_and(|s| s.is_remote(cx)) {
            return None;
        }
        self.cwd(cx)
    }

    pub fn auto_name(&self, cx: &App) -> String {
        let title = |s: &Surface| match s {
            Surface::Terminal(t) => {
                Some(t.read(cx).shown_title().trim().to_string()).filter(|t| !t.is_empty())
            }
            Surface::Browser(_) | Surface::Plugin(_) => None,
        };
        if let Some(t) = self
            .focused_surface()
            .and_then(title)
            .or_else(|| self.surfaces().find_map(title))
        {
            return t;
        }
        self.cwd(cx)
            .map(|c| {
                let t = tilde(&c);
                if t == "~" {
                    "Home".into()
                } else {
                    c.rsplit('/')
                        .find(|s| !s.is_empty())
                        .unwrap_or("/")
                        .to_string()
                }
            })
            .unwrap_or_else(|| format!("Workspace {}", self.id))
    }
}

/// A folder in the sidebar: a header named `name` above the workspaces whose
/// `group` is `id` and the groups whose `parent` is, which can be folded
/// away. Only a way to arrange workspaces: nothing on disk matches it.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: usize,
    pub name: String,
    pub color: Option<u32>,
    pub collapsed: bool,
    /// The "Cleanup" group: workspaces whose folder is being cleaned up and
    /// deleted. Always last in the sidebar, and never in or around another.
    pub cleanup: bool,
    /// The group it's in; None at the top level.
    pub parent: Option<usize>,
    /// Its place among what's beside it, as a workspace's `rank`.
    pub rank: i64,
}

impl Group {
    /// A new group in `parent`. Until it's [`place`]d it goes where the
    /// first of the workspaces in it is.
    pub fn new(id: usize, name: String, parent: Option<usize>) -> Self {
        Self {
            id,
            name,
            color: None,
            collapsed: false,
            cleanup: false,
            parent,
            rank: UNPLACED,
        }
    }
}

/// The rank of a group that goes where its first workspace is.
pub const UNPLACED: i64 = i64::MIN;

/// A row of the sidebar's tree, by its workspace's or group's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    Workspace(usize),
    Group(usize),
}

/// A place in the sidebar's tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The first thing in a group (None: at the top level).
    First(Option<usize>),
    /// The last thing in a group, or at the top level (above the cleanup
    /// group, which stays last).
    Last(Option<usize>),
    /// Right above a row, in the group that's in.
    Before(Row),
    /// Right below a row and all that's in it, in the group that's in.
    After(Row),
}

/// The name the cleanup group gets.
pub const CLEANUP_GROUP: &str = "Cleanup";

/// The ids of `group` and the groups around it, outermost first; empty for
/// None.
pub fn group_path(groups: &[Group], group: Option<usize>) -> Vec<usize> {
    let mut path = vec![];
    let mut next = group;
    while let Some(g) = next.and_then(|id| groups.iter().find(|g| g.id == id)) {
        // A loop can only come from a hand-edited session.
        if path.contains(&g.id) {
            break;
        }
        path.push(g.id);
        next = g.parent;
    }
    path.reverse();
    path
}

/// `group`'s name with those around it: `Work / API`.
pub fn group_label(groups: &[Group], group: usize) -> String {
    group_path(groups, Some(group))
        .iter()
        .filter_map(|id| groups.iter().find(|g| g.id == *id))
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Whether `w` is in `group`, or in a group somewhere inside it.
pub fn in_group(groups: &[Group], w: &Workspace, group: usize) -> bool {
    group_path(groups, w.group).contains(&group)
}

fn is_cleanup(groups: &[Group], group: Option<usize>) -> bool {
    group.is_some_and(|id| groups.iter().any(|g| g.id == id && g.cleanup))
}

fn rank(ws: &[Workspace], groups: &[Group], row: Row) -> Option<i64> {
    match row {
        Row::Workspace(id) => ws.iter().find(|w| w.id == id).map(|w| w.rank),
        Row::Group(id) => groups.iter().find(|g| g.id == id).map(|g| g.rank),
    }
}

/// The group `row` is in.
pub fn parent_of(ws: &[Workspace], groups: &[Group], row: Row) -> Option<usize> {
    match row {
        Row::Workspace(id) => ws.iter().find(|w| w.id == id)?.group,
        Row::Group(id) => groups.iter().find(|g| g.id == id)?.parent,
    }
}

/// What's right in group `parent` (None: at the top level), top to bottom.
pub fn rows_in(ws: &[Workspace], groups: &[Group], parent: Option<usize>) -> Vec<Row> {
    let mut rows: Vec<(bool, i64, Row)> = groups
        .iter()
        .filter(|g| g.parent == parent)
        .map(|g| (g.cleanup, g.rank, Row::Group(g.id)))
        .chain(
            ws.iter()
                .filter(|w| w.group == parent)
                .map(|w| (false, w.rank, Row::Workspace(w.id))),
        )
        .collect();
    rows.sort_by_key(|(cleanup, rank, _)| (*cleanup, *rank));
    rows.into_iter().map(|(_, _, row)| row).collect()
}

/// The sidebar's whole tree, top to bottom: each row and how many groups
/// it's in.
pub fn tree(ws: &[Workspace], groups: &[Group]) -> Vec<(Row, usize)> {
    fn walk(
        ws: &[Workspace],
        groups: &[Group],
        parent: Option<usize>,
        depth: usize,
        out: &mut Vec<(Row, usize)>,
    ) {
        for row in rows_in(ws, groups, parent) {
            out.push((row, depth));
            if let Row::Group(id) = row {
                walk(ws, groups, Some(id), depth + 1, out);
            }
        }
    }
    let mut out = Vec::with_capacity(ws.len() + groups.len());
    walk(ws, groups, None, 0, &mut out);
    out
}

/// Put the workspaces in the order the sidebar's tree has them, and number
/// its rows, leaving gaps for [`place`]. Mends groups in a loop or in one
/// that's gone, keeps the cleanup group last at the top level, and drops it
/// once it's empty. Other groups stay when they're empty.
pub fn tidy_groups(ws: &mut Vec<Workspace>, groups: &mut Vec<Group>) {
    groups.retain(|g| !g.cleanup || ws.iter().any(|w| w.group == Some(g.id)));
    let ids: Vec<usize> = groups.iter().map(|g| g.id).collect();
    let cleanup: Vec<usize> = groups.iter().filter(|g| g.cleanup).map(|g| g.id).collect();
    for i in 0..groups.len() {
        let g = &groups[i];
        let lost = g.cleanup
            || g.parent.is_some_and(|p| {
                !ids.contains(&p)
                    || cleanup.contains(&p)
                    || group_path(groups, Some(p)).contains(&g.id)
            });
        if lost {
            groups[i].parent = None;
        }
    }
    for w in ws.iter_mut() {
        if w.group.is_some_and(|g| !ids.contains(&g)) {
            w.group = None;
        }
    }
    for i in 0..groups.len() {
        if groups[i].rank == UNPLACED {
            let first = ws
                .iter()
                .filter(|w| in_group(groups, w, groups[i].id))
                .map(|w| w.rank)
                .min();
            groups[i].rank = first.map_or(i64::MAX, |r| r.saturating_sub(1));
        }
    }
    let mut at = std::collections::HashMap::new();
    for (i, (row, _)) in tree(ws, groups).into_iter().enumerate() {
        at.insert(row, 2 * i as i64);
    }
    for w in ws.iter_mut() {
        w.rank = at.get(&Row::Workspace(w.id)).copied().unwrap_or(i64::MAX);
    }
    for g in groups.iter_mut() {
        g.rank = at.get(&Row::Group(g.id)).copied().unwrap_or(i64::MAX);
    }
    ws.sort_by_key(|w| w.rank);
}

/// The group a row put at `to` is in.
pub fn place_parent(ws: &[Workspace], groups: &[Group], to: Place) -> Option<usize> {
    match to {
        Place::First(g) | Place::Last(g) => g,
        Place::Before(row) | Place::After(row) => parent_of(ws, groups, row),
    }
}

/// Whether `row` can go to `to`. A group doesn't go in itself, in a group
/// inside it or in the cleanup group, which itself stays where it is.
pub fn fits(ws: &[Workspace], groups: &[Group], row: Row, to: Place) -> bool {
    if let Place::Before(r) | Place::After(r) = to
        && rank(ws, groups, r).is_none()
    {
        return false;
    }
    match row {
        Row::Workspace(_) => true,
        Row::Group(id) => {
            let parent = place_parent(ws, groups, to);
            !is_cleanup(groups, Some(id))
                && !is_cleanup(groups, parent)
                && !group_path(groups, parent).contains(&id)
        }
    }
}

/// Move `row`, with all that's in it, to `to`. Returns whether it could.
pub fn place(ws: &mut Vec<Workspace>, groups: &mut Vec<Group>, row: Row, to: Place) -> bool {
    if !fits(ws, groups, row, to) {
        return false;
    }
    if to != Place::Before(row) && to != Place::After(row) {
        let parent = place_parent(ws, groups, to);
        let r = match to {
            Place::First(_) => i64::MIN + 1,
            Place::Last(_) => i64::MAX,
            Place::Before(x) => rank(ws, groups, x).unwrap_or(0).saturating_sub(1),
            Place::After(x) => rank(ws, groups, x).unwrap_or(0).saturating_add(1),
        };
        match row {
            Row::Workspace(id) => {
                if let Some(w) = ws.iter_mut().find(|w| w.id == id) {
                    (w.group, w.rank) = (parent, r);
                }
            }
            Row::Group(id) => {
                if let Some(g) = groups.iter_mut().find(|g| g.id == id) {
                    (g.parent, g.rank) = (parent, r);
                }
            }
        }
    }
    tidy_groups(ws, groups);
    true
}

/// The place in its own group that puts workspace `id` at `index` of the
/// workspaces, or as near as its group allows.
pub fn place_at(ws: &[Workspace], groups: &[Group], id: usize, index: usize) -> Place {
    let group = parent_of(ws, groups, Row::Workspace(id));
    let depth = group_path(groups, group).len();
    index
        .checked_sub(1)
        .and_then(|i| ws.iter().filter(|w| w.id != id).nth(i))
        .and_then(|above| {
            let path = group_path(groups, above.group);
            match path.get(depth) {
                Some(&g) if group.is_none() || path.contains(&group?) => Some(Row::Group(g)),
                _ if above.group == group => Some(Row::Workspace(above.id)),
                _ => None,
            }
        })
        .map_or(Place::First(group), Place::After)
}

/// Dissolve group `group`: what's in it takes its place.
pub fn dissolve(ws: &mut Vec<Workspace>, groups: &mut Vec<Group>, group: usize) {
    for row in rows_in(ws, groups, Some(group)) {
        place(ws, groups, row, Place::Before(Row::Group(group)));
    }
    groups.retain(|g| g.id != group);
    tidy_groups(ws, groups);
}

/// Where moving `row` one up or down takes it: past what's beside it, or,
/// for a workspace at its group's edge, out of the group. None if it can't.
pub fn nudged(ws: &[Workspace], groups: &[Group], row: Row, down: bool) -> Option<Place> {
    let parent = parent_of(ws, groups, row);
    let rows = rows_in(ws, groups, parent);
    let at = rows.iter().position(|r| *r == row)?;
    let next = if down {
        Some(at + 1)
    } else {
        at.checked_sub(1)
    };
    let place = if down { Place::After } else { Place::Before };
    let to = match next.and_then(|i| rows.get(i)) {
        Some(Row::Group(g)) if is_cleanup(groups, Some(*g)) => return None,
        Some(r) => place(*r),
        None if matches!(row, Row::Workspace(_)) => place(Row::Group(parent?)),
        None => return None,
    };
    fits(ws, groups, row, to).then_some(to)
}

/// What's checked out where `dir` is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Head {
    Branch(String),
    /// A detached HEAD: its commit, shortened.
    Detached(String),
}

/// What's checked out in the repo (or worktree) holding `dir`, read from
/// its `HEAD` file without running git: cheap enough for every frame.
pub fn git_head(dir: &str) -> Option<Head> {
    let mut p = std::path::PathBuf::from(dir);
    loop {
        let dot = p.join(".git");
        if dot.is_dir() {
            return read_head(&dot.join("HEAD"));
        }
        if dot.is_file() {
            let s = std::fs::read_to_string(&dot).ok()?;
            let gitdir = s.strip_prefix("gitdir:")?.trim();
            return read_head(&p.join(gitdir).join("HEAD"));
        }
        if !p.pop() {
            return None;
        }
    }
}

/// The branch, or a detached HEAD's short hash, as the sidebar shows it.
pub fn git_branch(dir: &str) -> Option<String> {
    git_head(dir).map(|h| match h {
        Head::Branch(b) | Head::Detached(b) => b,
    })
}

fn read_head(path: &std::path::Path) -> Option<Head> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim();
    Some(match s.strip_prefix("ref: refs/heads/") {
        Some(b) => Head::Branch(b.to_string()),
        None => Head::Detached(s.chars().take(7).collect()),
    })
}

/// Group inactive window tabs' surfaces into `(before_active, after_active)`
/// buckets per destination pane id, preserving window-tab order.
fn fold_slot_tabs<T>(
    targets: &[usize],
    inactive: Vec<(bool, Vec<(usize, Vec<T>)>)>,
) -> std::collections::HashMap<usize, (Vec<T>, Vec<T>)> {
    let mut out: std::collections::HashMap<usize, (Vec<T>, Vec<T>)> = targets
        .iter()
        .map(|&id| (id, (Vec::new(), Vec::new())))
        .collect();
    for (before, entries) in inactive {
        for (dest, tabs) in entries {
            let entry = out.entry(dest).or_default();
            if before {
                entry.0.extend(tabs);
            } else {
                entry.1.extend(tabs);
            }
        }
    }
    out
}

/// Split `tabs` around `active` into `(clamped_active, active_item, others)`
/// in original order.
fn unpack_tab_items<T>(mut tabs: Vec<T>, active: usize) -> (usize, T, Vec<T>) {
    let active = active.min(tabs.len() - 1);
    let active_item = tabs.remove(active);
    (active, active_item, tabs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: usize) -> Pane {
        Pane {
            id,
            tabs: vec![],
            active: 0,
        }
    }
    fn ids(n: &Node) -> Vec<usize> {
        n.panes().map(|p| p.id).collect()
    }

    #[test]
    fn window_tabs_hold_their_own_trees() {
        let mut ws = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        assert_eq!(ws.tab_count(), 1);
        ws.new_tab(pane(2));
        assert_eq!((ws.tab_count(), ws.active_tab, ws.focused_pane), (2, 1, 2));
        assert!(
            ws.root
                .split(2, Axis::Horizontal, false, pane(3), 100)
                .is_ok()
        );
        // Every tab's panes, in tab order; only the shown tab's are shown.
        assert_eq!(ws.panes().map(|p| p.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(
            ws.shown_panes().map(|p| p.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert!(ws.shows(3) && !ws.shows(1));
        assert!(ws.pane_mut(1).is_some());
        assert_eq!(ws.tab_of_pane(3), Some(1));

        // Focusing a pane of another tab shows that tab.
        ws.focused_pane = 1;
        ws.reveal_focus();
        assert_eq!((ws.active_tab, ws.focused_pane), (0, 1));
        assert_eq!(ws.tab_focused_pane(1), Some(2));

        // Closing a tab's last pane closes the tab, not the workspace.
        assert!(ws.remove_pane(1));
        assert_eq!((ws.tab_count(), ws.active_tab), (1, 0));
        assert_eq!(
            ws.shown_panes().map(|p| p.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert!(ws.remove_pane(3));
        assert!(!ws.remove_pane(2), "the last pane of the last tab stays");
    }

    #[test]
    fn closing_a_hidden_tabs_last_pane_keeps_the_shown_one() {
        let mut ws = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        ws.new_tab(pane(2));
        ws.new_tab(pane(3));
        assert_eq!(ws.active_tab, 2);
        assert!(ws.remove_pane(1));
        assert_eq!((ws.tab_count(), ws.active_tab, ws.focused_pane), (2, 1, 3));
    }

    #[test]
    fn migration_round_trip_and_slot_folding() {
        // Pure unpack -> fold round-trip preserves exact order and active index.
        let (active, kept, rest) = unpack_tab_items(vec![10, 20, 30, 40], 2);
        assert_eq!((active, kept, &rest), (2, 30, &vec![10, 20, 40]));
        let mut folded = fold_slot_tabs(
            &[1],
            vec![
                (true, vec![(1, vec![rest[0]])]),
                (true, vec![(1, vec![rest[1]])]),
                (false, vec![(1, vec![rest[2]])]),
            ],
        );
        let (mut pre, post) = folded.remove(&1).unwrap();
        let active_idx = pre.len();
        pre.push(kept);
        pre.extend(post);
        assert_eq!(pre, vec![10, 20, 30, 40]);
        assert_eq!(active_idx, 2);

        // Slot-zipping multi-pane inactive tabs + overflow + single-pane -> focused pane.
        let mut multi_folded = fold_slot_tabs(
            &[3, 4],
            vec![
                (true, vec![(3, vec![101]), (4, vec![102]), (4, vec![103])]),
                (false, vec![(4, vec![201])]),
            ],
        );
        assert_eq!(multi_folded.remove(&3).unwrap(), (vec![101], vec![]));
        assert_eq!(
            multi_folded.remove(&4).unwrap(),
            (vec![102, 103], vec![201])
        );

        // Multi-pane split workspace is kept intact when unpacking (Option A).
        let mut split_ws = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        assert!(
            split_ws
                .root
                .split(1, Axis::Horizontal, false, pane(2), 100)
                .is_ok()
        );
        let mut next_id = 10;
        split_ws.unpack_to_win_tabs(|| {
            next_id += 1;
            next_id
        });
        assert_eq!(split_ws.tab_count(), 1);
        assert_eq!(ids(&split_ws.root), vec![1, 2]);
        assert_eq!(next_id, 10);

        // Collapsing multi-tab workspace keeps active tab's splits and clears win_tabs.
        let mut ws = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        assert!(
            ws.root
                .split(1, Axis::Horizontal, false, pane(2), 100)
                .is_ok()
        );
        ws.new_tab(pane(3));
        assert!(
            ws.root
                .split(3, Axis::Horizontal, false, pane(4), 101)
                .is_ok()
        );
        ws.focused_pane = 4;
        ws.track_focus();
        ws.new_tab(pane(5));
        ws.activate_tab(1);
        ws.track_focus();
        assert_eq!((ws.tab_count(), ws.active_tab, ws.focused_pane), (3, 1, 4));

        ws.collapse_win_tabs();
        assert_eq!((ws.tab_count(), ws.active_tab, ws.focused_pane), (1, 0, 4));
        assert_eq!(ids(&ws.root), vec![3, 4]);
        assert_eq!(ws.prev_pane, None);
    }

    #[test]
    fn hidden_pane_split_zoom_preservation_and_tab_reorder() {
        let mut ws = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        assert!(
            ws.root
                .split(1, Axis::Horizontal, false, pane(2), 100)
                .is_ok()
        );
        ws.zoom = Some(1);
        ws.new_tab(pane(3));
        assert!(
            ws.root
                .split(3, Axis::Horizontal, false, pane(4), 101)
                .is_ok()
        );
        ws.zoom = Some(3);
        ws.new_tab(pane(5));
        assert_eq!(ws.active_tab, 2);

        // Splitting a pane inside a hidden window tab works.
        assert!(
            ws.split_pane_node(1, Axis::Vertical, false, pane(6), 102)
                .is_ok()
        );
        assert_eq!(ws.tab_root(0).unwrap().panes().count(), 3);

        // Removing a hidden tab's pane preserves the shown tab's zoom.
        ws.activate_tab(1);
        assert_eq!(ws.zoom, Some(3));
        assert!(ws.remove_pane(6));
        assert_eq!(ws.zoom, Some(3));

        // Closing the active tab's last pane swaps in the neighbor's zoom.
        ws.activate_tab(2);
        assert_eq!(ws.zoom, None);
        assert!(ws.remove_pane(5));
        assert_eq!(ws.active_tab, 1);
        assert_eq!(ws.zoom, Some(3));

        // Closing the sole leaf of a 1-pane shown tab drops the tab instead of leaving it empty.
        let mut two = Workspace::new(1, None, Node::Leaf(pane(10)), 10);
        two.new_tab(pane(11));
        assert!(two.remove_pane(11));
        assert_eq!(
            (two.tab_count(), two.active_tab, two.focused_pane),
            (1, 0, 10)
        );

        // move_win_tab reorders and tracks active_tab accurately.
        let mut tabs = Workspace::new(1, None, Node::Leaf(pane(1)), 1);
        tabs.new_tab(pane(2));
        tabs.new_tab(pane(3));
        tabs.activate_tab(1); // active = pane 2 at index 1
        assert!(tabs.move_win_tab(0, 2)); // [2, 3, 1], active_tab -> 0
        assert_eq!((tabs.active_tab, tabs.focused_pane), (0, 2));
        assert!(tabs.move_win_tab(0, 2)); // [3, 1, 2], active_tab -> 2
        assert_eq!((tabs.active_tab, tabs.focused_pane), (2, 2));
        assert!(tabs.move_win_tab(2, 1)); // [3, 2, 1], active_tab -> 1
        assert_eq!((tabs.active_tab, tabs.focused_pane), (1, 2));
    }

    #[test]
    fn split_and_remove_collapse_the_tree() {
        let mut root = Node::Leaf(pane(1));
        assert!(root.split(1, Axis::Horizontal, false, pane(2), 100).is_ok());
        assert!(root.split(1, Axis::Vertical, false, pane(3), 101).is_ok());
        assert_eq!(ids(&root), vec![1, 3, 2]);
        assert!(root.split(9, Axis::Vertical, false, pane(4), 102).is_err());

        *root.split_mut(100).unwrap() = 0.3;
        assert!(root.remove(1));
        assert_eq!(ids(&root), vec![3, 2]);
        assert_eq!(root.split_mut(100).copied(), Some(0.3));
        assert!(root.remove(2));
        assert!(matches!(root, Node::Leaf(Pane { id: 3, .. })));
        assert!(!root.remove(3), "root leaf is never removed");

        assert!(root.split(3, Axis::Horizontal, true, pane(5), 103).is_ok());
        assert_eq!(
            ids(&root),
            vec![5, 3],
            "left/up splits put the new pane first"
        );
    }

    #[test]
    fn wrap_splits_the_whole_tree() {
        let mut root = Node::Leaf(pane(1));
        assert!(root.split(1, Axis::Horizontal, false, pane(2), 100).is_ok());
        root.wrap(Dir::Down, pane(3), 101);
        assert_eq!(ids(&root), vec![1, 2, 3]);
        // ┌───┬───┐
        // │ 1 │ 2 │
        // ├───┴───┤
        // │   3   │
        // └───────┘
        assert_eq!(root.neighbor(1, Dir::Down), Some(3));
        assert_eq!(root.neighbor(2, Dir::Down), Some(3));
        assert_eq!(root.split_along(3, Axis::Vertical), Some(101));

        root.wrap(Dir::Left, pane(4), 102);
        assert_eq!(
            ids(&root),
            vec![4, 1, 2, 3],
            "left/up wraps put the new pane first"
        );
        assert_eq!(root.neighbor(3, Dir::Left), Some(4));
    }

    #[test]
    fn swap_and_last_pane() {
        let mut ws = Workspace::new(0, None, Node::Leaf(pane(1)), 1);
        assert!(
            ws.root
                .split(1, Axis::Horizontal, false, pane(2), 100)
                .is_ok()
        );
        // `active` stands in for the tabs, which need a window to make.
        ws.pane_mut(1).unwrap().active = 7;
        assert!(!ws.swap_pane(1, Dir::Left), "nothing left of pane 1");
        assert!(ws.swap_pane(1, Dir::Right));
        assert_eq!(ws.pane_mut(2).unwrap().active, 7);
        assert_eq!(ws.pane_mut(1).unwrap().active, 0);
        assert_eq!(ws.focused_pane, 2, "focus follows the swapped pane");

        assert_eq!(ws.last_pane(), Some(1));
        ws.focused_pane = 1;
        assert_eq!(ws.last_pane(), Some(2));
        assert!(ws.root.remove(2));
        assert_eq!(ws.last_pane(), None, "a closed pane isn't last");
    }

    #[test]
    fn closing_the_focused_pane_focuses_the_one_before() {
        let mut ws = Workspace::new(0, None, Node::Leaf(pane(1)), 1);
        for (i, id) in [2, 3, 4].into_iter().enumerate() {
            let last = id - 1;
            assert!(
                ws.root
                    .split(last, Axis::Horizontal, false, pane(id), 100 + i)
                    .is_ok()
            );
        }
        assert_eq!(ids(&ws.root), vec![1, 2, 3, 4]);
        ws.focused_pane = 3;
        assert!(ws.remove_pane(3));
        assert_eq!(ws.focused_pane, 2);
        assert!(ws.remove_pane(2));
        assert_eq!(ws.focused_pane, 1);
        assert!(ws.remove_pane(1));
        assert_eq!(
            ws.focused_pane, 4,
            "closing the first focuses the new first"
        );
        ws.root.split(4, Axis::Horizontal, false, pane(5), 200).ok();
        ws.focused_pane = 5;
        assert!(ws.remove_pane(4));
        assert_eq!(ws.focused_pane, 5, "an unfocused close keeps focus");
        assert!(!ws.remove_pane(5));
    }

    #[test]
    fn zoom_follows_focus() {
        let mut ws = Workspace::new(0, None, Node::Leaf(pane(1)), 1);
        assert!(!ws.toggle_zoom(), "a lone pane has nothing to zoom");
        assert!(
            ws.root
                .split(1, Axis::Horizontal, false, pane(2), 100)
                .is_ok()
        );
        assert!(ws.toggle_zoom());
        assert_eq!(ws.zoomed(), Some(1));
        assert!(ws.shows(1) && !ws.shows(2));
        assert!(ws.toggle_zoom());
        assert_eq!(ws.zoomed(), None);
        assert!(ws.shows(2));

        ws.toggle_zoom();
        ws.focused_pane = 2;
        assert_eq!(ws.zoomed(), None, "focusing another pane unzooms");
        ws.focused_pane = 1;
        assert_eq!(ws.zoomed(), None, "and coming back doesn't rezoom");

        ws.toggle_zoom();
        ws.root.remove(2);
        assert_eq!(ws.zoomed(), None, "the last pane left isn't zoomed");
    }

    fn wss(groups: &[Option<usize>]) -> Vec<Workspace> {
        groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let mut w = Workspace::new(i, None, Node::Leaf(pane(i)), i);
                w.group = *g;
                w.rank = 2 * i as i64;
                w
            })
            .collect()
    }
    fn group(id: usize) -> Group {
        Group::new(id, format!("g{id}"), None)
    }
    fn inside(id: usize, parent: usize) -> Group {
        Group::new(id, format!("g{id}"), Some(parent))
    }
    fn cleanup(id: usize) -> Group {
        Group {
            cleanup: true,
            ..group(id)
        }
    }
    /// The tree as text: `7[0 8[] 1] 2`.
    fn show(ws: &[Workspace], groups: &[Group]) -> String {
        fn list(ws: &[Workspace], groups: &[Group], parent: Option<usize>) -> String {
            let rows: Vec<String> = rows_in(ws, groups, parent)
                .into_iter()
                .map(|r| match r {
                    Row::Workspace(id) => id.to_string(),
                    Row::Group(id) => format!("{id}[{}]", list(ws, groups, Some(id))),
                })
                .collect();
            rows.join(" ")
        }
        // The list is always the tree's workspaces, in order.
        let flat: Vec<Row> = tree(ws, groups)
            .into_iter()
            .map(|(r, _)| r)
            .filter(|r| matches!(r, Row::Workspace(_)))
            .collect();
        let ids: Vec<Row> = ws.iter().map(|w| Row::Workspace(w.id)).collect();
        assert_eq!(flat, ids);
        list(ws, groups, None)
    }
    use Row::{Group as G, Workspace as W};

    #[test]
    fn tidying_lays_out_the_tree() {
        // 7 holds 8, which holds 9; 5 isn't a group.
        let mut groups = vec![inside(9, 8), inside(8, 7), group(7), cleanup(6)];
        let mut ws = wss(&[Some(6), Some(7), None, Some(9), Some(7), Some(8), Some(5)]);
        tidy_groups(&mut ws, &mut groups);
        assert_eq!(show(&ws, &groups), "7[1 8[9[3] 5] 4] 2 6 6[0]");
        assert_eq!(group_path(&groups, Some(9)), [7, 8, 9]);
        let before = (show(&ws, &groups), groups.clone());
        tidy_groups(&mut ws, &mut groups);
        assert_eq!((show(&ws, &groups), groups.clone()), before, "settled");
    }

    #[test]
    fn broken_nesting_is_mended() {
        let mut groups = vec![inside(7, 8), inside(8, 7), inside(9, 99)];
        let mut ws = wss(&[Some(7), Some(8), Some(9)]);
        tidy_groups(&mut ws, &mut groups);
        assert_eq!(show(&ws, &groups), "7[0 8[1]] 9[2]");
    }

    #[test]
    fn empty_groups_keep_their_place() {
        let mut groups = vec![group(7), inside(8, 7), cleanup(9)];
        let mut ws = wss(&[None, Some(8), None, Some(9)]);
        tidy_groups(&mut ws, &mut groups);
        assert_eq!(show(&ws, &groups), "0 7[8[1]] 2 9[3]");
        assert!(place(&mut ws, &mut groups, W(1), Place::First(None)));
        assert_eq!(show(&ws, &groups), "1 0 7[8[]] 2 9[3]");
        assert!(place(&mut ws, &mut groups, W(3), Place::After(G(7))));
        assert_eq!(show(&ws, &groups), "1 0 7[8[]] 3 2", "cleanup goes");
        ws.remove(1);
        tidy_groups(&mut ws, &mut groups);
        assert_eq!(show(&ws, &groups), "1 7[8[]] 3 2");
        assert!(place(&mut ws, &mut groups, G(8), Place::Last(None)));
        assert!(place(&mut ws, &mut groups, G(7), Place::Last(Some(8))));
        assert_eq!(show(&ws, &groups), "1 3 2 8[7[]]");
    }

    #[test]
    fn placing_rows() {
        let mut groups = vec![group(7), group(8), cleanup(9)];
        let mut ws = wss(&[Some(7), Some(7), None, Some(8), Some(9)]);
        tidy_groups(&mut ws, &mut groups);
        let mut go = |row, to| {
            let ok = place(&mut ws, &mut groups, row, to);
            (ok, show(&ws, &groups))
        };
        let t = |s: &str| (true, s.to_string());
        assert_eq!(go(G(8), Place::After(W(0))), t("7[0 8[3] 1] 2 9[4]"));
        let no = (false, "7[0 8[3] 1] 2 9[4]".to_string());
        assert_eq!(go(G(7), Place::First(Some(8))), no);
        assert_eq!(go(G(7), Place::Before(W(3))), no);
        assert_eq!(go(G(7), Place::Last(Some(9))), no);
        assert_eq!(go(G(9), Place::First(None)), no);
        assert_eq!(go(W(2), Place::After(W(77))), no);
        assert_eq!(go(W(3), Place::After(W(3))), t("7[0 8[3] 1] 2 9[4]"));
        assert_eq!(go(W(2), Place::Before(G(8))), t("7[0 2 8[3] 1] 9[4]"));
        assert_eq!(go(W(3), Place::Last(None)), t("7[0 2 8[] 1] 3 9[4]"));
        assert_eq!(go(W(0), Place::Last(Some(8))), t("7[2 8[0] 1] 3 9[4]"));
        assert_eq!(go(G(7), Place::Last(None)), t("3 7[2 8[0] 1] 9[4]"));
        assert_eq!(go(W(3), Place::After(G(9))), t("7[2 8[0] 1] 3 9[4]"));
        dissolve(&mut ws, &mut groups, 7);
        assert_eq!(show(&ws, &groups), "2 8[0] 1 3 9[4]");
    }

    #[test]
    fn nudging_rows() {
        let mut groups = vec![group(7), inside(8, 7), cleanup(9)];
        let mut ws = wss(&[Some(7), Some(8), None, Some(9)]);
        tidy_groups(&mut ws, &mut groups);
        let mut go = |row, down| {
            let to = nudged(&ws, &groups, row, down)?;
            assert!(place(&mut ws, &mut groups, row, to));
            Some(show(&ws, &groups))
        };
        assert_eq!(go(W(0), true).unwrap(), "7[8[1] 0] 2 9[3]", "past 8");
        assert_eq!(go(G(8), true).unwrap(), "7[0 8[1]] 2 9[3]");
        assert_eq!(go(G(8), true), None, "groups stay in theirs");
        assert_eq!(go(W(1), true).unwrap(), "7[0 8[] 1] 2 9[3]", "out of 8");
        assert_eq!(go(W(1), true).unwrap(), "7[0 8[]] 1 2 9[3]");
        assert_eq!(go(W(1), false).unwrap(), "1 7[0 8[]] 2 9[3]", "past 7");
        assert_eq!(go(W(1), false), None);
        assert_eq!(go(W(2), true), None, "not below cleanup");
        assert_eq!(go(G(9), false), None);
    }

    #[test]
    fn placing_by_index() {
        let mut groups = vec![group(7), inside(8, 7)];
        let mut ws = wss(&[None, Some(7), Some(8), Some(7), None]);
        tidy_groups(&mut ws, &mut groups);
        assert_eq!(show(&ws, &groups), "0 7[1 8[2] 3] 4");
        let at = |id, i| place_at(&ws, &groups, id, i);
        assert_eq!(at(4, 0), Place::First(None));
        assert_eq!(at(4, 1), Place::After(W(0)));
        assert_eq!(at(4, 2), Place::After(G(7)));
        assert_eq!(at(1, 0), Place::First(Some(7)));
        assert_eq!(at(1, 2), Place::After(G(8)));
        assert_eq!(at(1, 3), Place::After(W(3)));
        assert_eq!(at(2, 4), Place::First(Some(8)));
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#ff9500"), Some(0xff9500));
        assert_eq!(parse_color("0a0"), Some(0x00aa00));
        assert_eq!(parse_color("#ff95"), None);
        assert_eq!(parse_color("orange"), None);
    }

    #[test]
    fn neighbor_follows_the_layout() {
        // ┌───┬───┐
        // │   │ 2 │
        // │ 1 ├─┬─┤
        // │   │3│4│
        // └───┴─┴─┘
        let mut root = Node::Leaf(pane(1));
        assert!(root.split(1, Axis::Horizontal, false, pane(2), 100).is_ok());
        assert!(root.split(2, Axis::Vertical, false, pane(3), 101).is_ok());
        assert!(root.split(3, Axis::Horizontal, false, pane(4), 102).is_ok());
        *root.split_mut(101).unwrap() = 0.3;

        assert_eq!(
            root.neighbor(1, Dir::Right),
            Some(3),
            "more overlap with the bigger lower half"
        );
        assert_eq!(root.neighbor(1, Dir::Left), None);
        assert_eq!(root.neighbor(2, Dir::Left), Some(1));
        assert_eq!(root.neighbor(2, Dir::Down), Some(3));
        assert_eq!(root.neighbor(3, Dir::Up), Some(2));
        assert_eq!(root.neighbor(4, Dir::Up), Some(2));
        assert_eq!(
            root.neighbor(4, Dir::Left),
            Some(3),
            "nearest wins over farther pane 1"
        );
        assert_eq!(root.neighbor(3, Dir::Left), Some(1));
        assert_eq!(root.neighbor(3, Dir::Down), None);
        assert_eq!(root.neighbor(9, Dir::Up), None);

        assert_eq!(
            root.split_along(4, Axis::Horizontal),
            Some(102),
            "innermost split wins"
        );
        assert_eq!(root.split_along(2, Axis::Horizontal), Some(100));
        assert_eq!(root.split_along(3, Axis::Vertical), Some(101));
        assert_eq!(root.split_along(1, Axis::Vertical), None);
        assert_eq!(root.split_along(9, Axis::Horizontal), None);
    }
}
