//! The sidebar: a row per workspace under group headers, in the order
//! you've dragged them into, each with its name, description, color, latest
//! notification, status and branch. Right-click a row or header for its
//! menu. What a row shows follows the config file's `sidebar` keys
//! (`settings::SidebarSettings`), cmux's names for the same things.

use crate::{
    AbroMux, Hints, SIDEBAR_WIDTH, TITLEBAR_H, focus_selected, hint_pill, one_line,
    paths::tilde,
    pins::DIGITS,
    select_all_on_double_click,
    settings::{IndicatorStyle, Placement, Settings},
    shortcut_digit,
    theme::*,
    titlebar,
    workspace::{self, Group, GroupMove, Workspace, group_span},
};
use gpui::{prelude::*, *};
use gpui_component::{
    WindowExt,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    notification::Notification,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How far a group's workspaces sit in from the sidebar's edge.
const GROUP_INDENT: f32 = 18.;
/// A workspace title's line height (unzoomed), which its rename field
/// matches so the row keeps its height while renaming.
const TITLE_LINE: f32 = 20.;
/// The most description lines a row shows.
const DESCRIPTION_LINES: usize = 6;
/// How long a row's hover look (its tint and its × or + button) takes to
/// fade all the way in or out.
const HOVER_FADE: Duration = Duration::from_millis(180);

/// Moves at once, so it doesn't feel late, then settles: gentler than
/// `ease_out_quint`, which is all but done in a few frames.
fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// A sidebar row that fades its hover look in and out.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverRow {
    Workspace(usize),
    Group(usize),
}

/// Rows the mouse is over or has just left.
#[derive(Default)]
pub struct HoverFades {
    rows: HashMap<HoverRow, HoverFade>,
    /// Counts changes, so each fade is a new animation.
    changes: usize,
}

/// A row's hover look fading in (`on`) or out, from how far in it was
/// when the mouse came or went, so turning back midway doesn't jump.
#[derive(Clone, Copy)]
struct HoverFade {
    on: bool,
    from: f32,
    at: Instant,
    n: usize,
}

impl HoverFade {
    fn to(&self) -> f32 {
        if self.on { 1. } else { 0. }
    }

    /// A partial fade takes its share of the full one's time.
    fn duration(&self) -> Duration {
        HOVER_FADE.mul_f32((self.to() - self.from).abs().max(0.01))
    }

    fn progress(&self) -> f32 {
        (self.at.elapsed().as_secs_f32() / self.duration().as_secs_f32()).min(1.)
    }

    /// How far in the hover look is now, 0 to 1.
    fn level(&self) -> f32 {
        self.from + (self.to() - self.from) * ease_out_cubic(self.progress())
    }
}

impl HoverFades {
    fn set(&mut self, row: HoverRow, on: bool) -> bool {
        let old = self.rows.get(&row);
        if old.is_some_and(|f| f.on == on) || (old.is_none() && !on) {
            return false;
        }
        let from = old.map_or(0., HoverFade::level);
        self.changes += 1;
        self.rows.insert(
            row,
            HoverFade {
                on,
                from,
                at: Instant::now(),
                n: self.changes,
            },
        );
        true
    }

    /// `el` faded with `row`'s hover: hidden (not just transparent, so
    /// it takes no clicks) once it has faded out.
    fn apply<E: IntoElement + Styled + 'static>(
        &self,
        row: HoverRow,
        part: &'static str,
        el: E,
    ) -> AnyElement {
        self.fade(row, part, el, false)
    }

    /// `el` fading out as `row`'s hover look fades in, and back: what the
    /// hover look takes the place of.
    fn apply_inverse<E: IntoElement + Styled + 'static>(
        &self,
        row: HoverRow,
        part: &'static str,
        el: E,
    ) -> AnyElement {
        self.fade(row, part, el, true)
    }

    fn fade<E: IntoElement + Styled + 'static>(
        &self,
        row: HoverRow,
        part: &'static str,
        el: E,
        inverse: bool,
    ) -> AnyElement {
        let flip = |x: f32| if inverse { 1. - x } else { x };
        match self.rows.get(&row).copied() {
            Some(f) if f.progress() < 1. => {
                let (from, to) = (flip(f.from), flip(f.to()));
                el.with_animation(
                    (part, f.n),
                    Animation::new(f.duration()).with_easing(ease_out_cubic),
                    move |el, t| el.opacity(from + (to - from) * t),
                )
                .into_any_element()
            }
            Some(f) if f.on != inverse => el.into_any_element(),
            None if inverse => el.into_any_element(),
            _ => el.invisible().into_any_element(),
        }
    }
}

impl AbroMux {
    fn set_hover(&mut self, row: HoverRow, on: bool, cx: &mut Context<Self>) {
        if self.hover_fades.set(row, on) {
            cx.notify();
        }
    }
}

/// A workspace row being dragged.
#[derive(Clone)]
pub struct DraggedWorkspace {
    id: usize,
    name: SharedString,
}

/// A group header being dragged, which moves the whole group.
#[derive(Clone)]
pub struct DraggedGroup {
    id: usize,
    name: SharedString,
}

impl Render for DraggedWorkspace {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        drag_chip(self.name.clone())
    }
}

impl Render for DraggedGroup {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        drag_chip(self.name.clone())
    }
}

fn drag_chip(name: SharedString) -> Div {
    div()
        .w(px(SIDEBAR_WIDTH - 16.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(pal().accent))
        .bg(rgb(pal().pane_bg))
        .opacity(0.9)
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(pal().text))
        .font_family(abromux_platform::fonts::ui())
        .truncate()
        .child(name)
}

/// `path` as the sidebar shows it: `~/code/api`, or `…/api` with
/// `pathLastSegmentOnly`.
fn short_path(path: &str, last_only: bool) -> String {
    let t = tilde(path);
    if !last_only || t == "~" || t == "/" {
        return t;
    }
    match t.trim_end_matches('/').rsplit_once('/') {
        Some((head, last)) if !head.is_empty() && head != "~" => format!("…/{last}"),
        _ => t,
    }
}

/// The folder a workspace is grouped by: its repository's root, else its
/// directory.
fn group_key(cwd: &str) -> String {
    // Components drop a trailing slash, so `a/` and `a` match.
    let cwd: std::path::PathBuf = std::path::Path::new(cwd).components().collect();
    let cwd = cwd.to_string_lossy().into_owned();
    let mut p = std::path::PathBuf::from(&cwd);
    loop {
        if p.join(".git").exists() {
            return p.to_string_lossy().into_owned();
        }
        if !p.pop() {
            return cwd;
        }
    }
}

fn folder_name(path: &str) -> String {
    if tilde(path) == "~" {
        return "Home".into();
    }
    path.rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("/")
        .to_string()
}

impl AbroMux {
    pub(crate) fn ws_index(&self, id: usize) -> Option<usize> {
        self.workspaces.iter().position(|w| w.id == id)
    }

    /// Run `f` on the workspaces and groups, keeping the same workspace
    /// selected however the order changes.
    pub(crate) fn rearrange<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Vec<Workspace>, &mut Vec<Group>) -> R,
    ) -> R {
        let active = self.workspaces.get(self.active).map(|w| w.id);
        let r = f(&mut self.workspaces, &mut self.groups);
        workspace::tidy_groups(&mut self.workspaces, &mut self.groups);
        if let Some(i) = active.and_then(|id| self.ws_index(id)) {
            self.active = i;
        }
        cx.notify();
        r
    }

    /// Apply `f` to the order, as [`rearrange`](Self::rearrange) does, and
    /// return the workspace ids in their new order. With `dry`, the order
    /// is put back afterwards, so this only tells what `f` would do.
    pub(crate) fn reorder(
        &mut self,
        dry: bool,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Vec<Workspace>, &mut Vec<Group>),
    ) -> Vec<usize> {
        let before: Vec<(usize, Option<usize>)> =
            self.workspaces.iter().map(|w| (w.id, w.group)).collect();
        let groups = self.groups.clone();
        self.rearrange(cx, f);
        let after = self.workspaces.iter().map(|w| w.id).collect();
        if dry {
            self.rearrange(cx, |ws, gs| {
                ws.sort_by_key(|w| before.iter().position(|(id, _)| *id == w.id));
                for (w, (_, g)) in ws.iter_mut().zip(&before) {
                    w.group = *g;
                }
                *gs = groups;
            });
        }
        after
    }

    /// Where a new workspace goes and the group it joins, given the
    /// selected one and the `newWorkspacePlacement` settings.
    pub(crate) fn new_workspace_slot(&self, cx: &App) -> (usize, Option<usize>) {
        let s = cx.global::<Settings>();
        let n = self.workspaces.len();
        let Some(cur) = self.workspaces.get(self.active) else {
            return (n, None);
        };
        // Nothing new joins the cleanup group; outside it, it lands above.
        if let Some(g) = cur.group
            && !self.groups.iter().any(|x| x.id == g && x.cleanup)
            && let Some((start, end)) = group_span(&self.workspaces, g)
        {
            let at = match s.workspace_groups.new_workspace_placement {
                Placement::Top => start + 1,
                Placement::AfterCurrent => self.active + 1,
                Placement::End => end,
            };
            return (at, Some(g));
        }
        let at = match s.app.new_workspace_placement {
            Placement::Top => 0,
            Placement::AfterCurrent => self.active + 1,
            Placement::End => n,
        };
        (at, None)
    }

    /// Move workspace `from` to just before or `after` workspace `onto`,
    /// into `onto`'s group, except that just above a group's first
    /// workspace is outside the group.
    pub(crate) fn drop_workspace(
        &mut self,
        from: usize,
        onto: usize,
        after: bool,
        cx: &mut Context<Self>,
    ) {
        let n = self.workspaces.len();
        if from >= n || onto >= n {
            return;
        }
        let mut group = self.workspaces[onto].group;
        let first_of_group = onto == 0 || self.workspaces[onto - 1].group != group;
        if !after && first_of_group {
            group = None;
        }
        // The slot in the list without `from`.
        let mut to = onto + after as usize;
        if from < to {
            to -= 1;
        }
        if to == from && group == self.workspaces[from].group {
            return;
        }
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, from, to, group)
        });
    }

    /// Put workspace `from` first in group `group` (dropped on its header).
    pub(crate) fn drop_on_group(&mut self, from: usize, group: usize, cx: &mut Context<Self>) {
        let Some((start, _)) = group_span(&self.workspaces, group) else {
            return;
        };
        let to = if from < start { start - 1 } else { start };
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, from, to, Some(group))
        });
    }

    /// Move group `group` as a block to where workspace `onto` (or the group
    /// it's in) is.
    pub(crate) fn drop_group(&mut self, group: usize, onto: usize, cx: &mut Context<Self>) {
        let Some((start, end)) = group_span(&self.workspaces, group) else {
            return;
        };
        if (start..end).contains(&onto) {
            return;
        }
        // Land beside the target's whole group, never inside it.
        let (t0, t1) = match self.workspaces[onto].group {
            Some(g) => group_span(&self.workspaces, g).unwrap_or((onto, onto + 1)),
            None => (onto, onto + 1),
        };
        self.rearrange(cx, |ws, _| {
            let block: Vec<Workspace> = ws.drain(start..end).collect();
            let at = if onto > start { t1 - block.len() } else { t0 };
            ws.splice(at..at, block);
        });
    }

    /// Move a workspace one place up or down. Inside a group it stays in the
    /// group until it reaches the edge, then steps out; outside one it hops
    /// over a whole group.
    pub(crate) fn nudge_workspace(&mut self, index: usize, down: bool, cx: &mut Context<Self>) {
        let n = self.workspaces.len();
        if index >= n {
            return;
        }
        let group = self.workspaces[index].group;
        let next = if down {
            index + 1
        } else {
            index.wrapping_sub(1)
        };
        let neighbor = self.workspaces.get(next).map(|w| w.group);
        let (to, group) = match (group, neighbor) {
            (None, None) => return,
            // At the end of the list: a grouped one just leaves its group.
            (Some(_), None) => (index, None),
            (Some(g), Some(ng)) if ng == Some(g) => (next, group),
            (Some(_), Some(_)) => (index, None),
            (None, Some(Some(g))) => {
                let (start, end) = group_span(&self.workspaces, g).expect("in it");
                if down { (end - 1, None) } else { (start, None) }
            }
            (None, Some(None)) => (next, None),
        };
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, index, to, group)
        });
    }

    pub(crate) fn workspace_to_top(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.get(index) else {
            return;
        };
        let group = w.group;
        let to = group
            .and_then(|g| group_span(&self.workspaces, g))
            .map_or(0, |(start, _)| start);
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, index, to, group)
        });
    }

    /// To the end of its group, or of the list (above the cleanup group, which
    /// stays last).
    pub(crate) fn workspace_to_bottom(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.get(index) else {
            return;
        };
        let group = w.group;
        let cleanup = self
            .groups
            .iter()
            .find(|g| g.cleanup)
            .and_then(|g| group_span(&self.workspaces, g.id));
        // An index into the list without it.
        let to = match (group, cleanup) {
            (Some(g), _) => group_span(&self.workspaces, g).map_or(index, |(_, end)| end - 1),
            (None, Some((start, _))) if index < start => start - 1,
            (None, Some((start, _))) => start,
            (None, None) => self.workspaces.len() - 1,
        };
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, index, to, group)
        });
    }

    /// Move workspace `from` out of its group to the end of the list (above
    /// the cleanup group, which stays last); dropped below the last row.
    pub(crate) fn drop_workspace_at_end(&mut self, from: usize, cx: &mut Context<Self>) {
        let n = self.workspaces.len();
        if from >= n {
            return;
        }
        let cleanup = self
            .groups
            .iter()
            .find(|g| g.cleanup)
            .and_then(|g| group_span(&self.workspaces, g.id));
        // An index into the list without it.
        let to = match cleanup {
            Some((start, _)) if from < start => start - 1,
            Some((start, _)) => start,
            None => n - 1,
        };
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, from, to, None)
        });
    }

    /// Move group `group` as a block: past one neighbor, or to the top or
    /// bottom (above the cleanup group).
    pub(crate) fn move_group(&mut self, group: usize, to: GroupMove, cx: &mut Context<Self>) {
        self.rearrange(cx, |ws, groups| {
            workspace::move_group(ws, groups, group, to);
        });
    }

    /// A new group holding workspace `index`, named after its folder.
    pub(crate) fn new_group(&mut self, index: usize, cx: &mut Context<Self>) -> Option<usize> {
        let w = self.workspaces.get(index)?;
        let name = w
            .cwd(cx)
            .map_or_else(|| w.name(cx), |c| folder_name(&group_key(&c)));
        self.next_group += 1;
        let id = self.next_group;
        self.groups.push(Group {
            id,
            name,
            color: None,
            collapsed: false,
            cleanup: false,
        });
        self.workspaces[index].group = Some(id);
        self.rearrange(cx, |_, _| ());
        Some(id)
    }

    /// [`Self::new_group`], then open its header's rename field with the
    /// name selected, so typing replaces it.
    pub(crate) fn new_group_and_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(g) = self.new_group(index, cx)
            && self.sidebar
        {
            self.start_group_rename(g, window, cx);
        }
    }

    /// Put workspace `index` last in group `group`, or out of any with None.
    pub(crate) fn set_group(&mut self, index: usize, group: Option<usize>, cx: &mut Context<Self>) {
        if index >= self.workspaces.len() || self.workspaces[index].group == group {
            return;
        }
        let to = match group.and_then(|g| group_span(&self.workspaces, g)) {
            Some((_, end)) if index < end => end - 1,
            Some((_, end)) => end,
            // Leaving a group: just past its end.
            None => match self.workspaces[index].group {
                Some(g) => group_span(&self.workspaces, g).map_or(index, |(_, e)| e - 1),
                None => index,
            },
        };
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, index, to, group)
        });
    }

    /// Move workspace `index` into the "Cleanup" group (made if need be),
    /// which stays last in the sidebar. Returns its new index.
    pub(crate) fn move_to_cleanup(&mut self, index: usize, cx: &mut Context<Self>) -> usize {
        let Some(id) = self.workspaces.get(index).map(|w| w.id) else {
            return index;
        };
        let group = match self.groups.iter().find(|g| g.cleanup) {
            Some(g) => g.id,
            None => {
                self.next_group += 1;
                self.groups.push(Group {
                    id: self.next_group,
                    name: workspace::CLEANUP_GROUP.into(),
                    color: None,
                    collapsed: false,
                    cleanup: true,
                });
                self.next_group
            }
        };
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group) {
            g.collapsed = false;
        }
        let to = self.workspaces.len() - 1;
        self.rearrange(cx, |ws, groups| {
            workspace::move_workspace(ws, groups, index, to, Some(group))
        });
        self.ws_index(id).unwrap_or(index)
    }

    pub(crate) fn ungroup(&mut self, group: usize, cx: &mut Context<Self>) {
        self.rearrange(cx, |ws, _| {
            for w in ws.iter_mut().filter(|w| w.group == Some(group)) {
                w.group = None;
            }
        });
    }

    /// Group the workspaces that aren't in one by repository (or folder),
    /// where two or more share it. Returns how many groups it made.
    pub(crate) fn group_by_folder(&mut self, cx: &mut Context<Self>) -> usize {
        let keys: Vec<Option<String>> = self
            .workspaces
            .iter()
            .map(|w| {
                w.group
                    .is_none()
                    .then(|| w.cwd(cx).map(|c| group_key(&c)))
                    .flatten()
            })
            .collect();
        let mut made = 0;
        let mut seen: Vec<&String> = vec![];
        for k in keys.iter().flatten() {
            if seen.contains(&k) || keys.iter().filter(|o| o.as_ref() == Some(k)).count() < 2 {
                continue;
            }
            seen.push(k);
            self.next_group += 1;
            let id = self.next_group;
            self.groups.push(Group {
                id,
                name: folder_name(k),
                color: None,
                collapsed: false,
                cleanup: false,
            });
            for (w, wk) in self.workspaces.iter_mut().zip(&keys) {
                if wk.as_ref() == Some(k) {
                    w.group = Some(id);
                }
            }
            made += 1;
        }
        self.rearrange(cx, |_, _| ());
        made
    }

    /// A new workspace on another machine joins its server's group (one
    /// with a workspace of that server in it, else a new one named after
    /// it), unless it's in a group already: the sidebar groups by host.
    pub(crate) fn join_server_group(&mut self, wi: usize, cx: &mut Context<Self>) {
        let Some(host) = self.workspaces.get(wi).and_then(|w| w.host.clone()) else {
            return;
        };
        if self.workspaces[wi].group.is_some() {
            return;
        }
        let group = self
            .workspaces
            .iter()
            .filter(|w| w.host.as_deref() == Some(host.as_str()))
            .find_map(|w| w.group)
            .unwrap_or_else(|| {
                self.next_group += 1;
                self.groups.push(Group {
                    id: self.next_group,
                    name: crate::servers::label(&host),
                    color: None,
                    collapsed: false,
                    cleanup: false,
                });
                self.next_group
            });
        self.set_group(wi, Some(group), cx);
    }

    /// Group the workspaces on other machines that aren't in a group yet,
    /// one group per server, named after it. Returns how many it made.
    pub(crate) fn group_by_server(&mut self, cx: &mut Context<Self>) -> usize {
        let mut made = 0;
        let hosts: Vec<String> = self
            .workspaces
            .iter()
            .filter(|w| w.group.is_none())
            .filter_map(|w| w.host.clone())
            .fold(vec![], |mut v, h| {
                if !v.contains(&h) {
                    v.push(h);
                }
                v
            });
        for h in hosts {
            self.next_group += 1;
            let id = self.next_group;
            self.groups.push(Group {
                id,
                name: crate::servers::label(&h),
                color: None,
                collapsed: false,
                cleanup: false,
            });
            for w in self.workspaces.iter_mut() {
                if w.group.is_none() && w.host.as_deref() == Some(&h) {
                    w.group = Some(id);
                }
            }
            made += 1;
        }
        self.rearrange(cx, |_, _| ());
        made
    }

    pub(crate) fn toggle_group(&mut self, group: usize, cx: &mut Context<Self>) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group) {
            g.collapsed = !g.collapsed;
            cx.notify();
        }
    }

    /// A new workspace in group `group`, in its first workspace's folder.
    fn new_workspace_in_group(
        &mut self,
        group: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start, _)) = group_span(&self.workspaces, group) else {
            return;
        };
        let cwd = self.workspaces[start].cwd(cx);
        // Selecting one of its workspaces makes the new one land in the group.
        self.active = start;
        self.new_workspace(cwd, window, cx);
    }

    /// Edit workspace `index`'s description under its name (⌥⌘E). Return
    /// saves, ⇧↩ (which the field doesn't bind) starts a new line, an empty one
    /// clears it.
    pub(crate) fn start_describe(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspaces.get(index) else {
            return;
        };
        let (id, text) = (ws.id, ws.description.clone().unwrap_or_default());
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .auto_grow(1, DESCRIPTION_LINES)
                .placeholder("Description")
                .default_value(text)
        });
        cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                // Return reaches the field's own binding first, which has
                // already put a newline at the cursor: take it out and save.
                InputEvent::PressEnter { secondary: false } => {
                    let (text, at) = {
                        let i = input.read(cx);
                        (i.value().to_string(), i.cursor())
                    };
                    let text = match at.checked_sub(1) {
                        Some(nl) if text.get(nl..at) == Some("\n") => {
                            format!("{}{}", &text[..nl], &text[at..])
                        }
                        _ => text,
                    };
                    this.finish_describe(Some(text), window, cx);
                }
                InputEvent::Blur => {
                    this.describing = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        focus_selected(&input, window, cx);
        self.describing = Some((id, input));
        cx.notify();
    }

    /// Close the description editor, saving `text` if given.
    fn finish_describe(
        &mut self,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, _)) = self.describing.take() else {
            return;
        };
        if let (Some(text), Some(i)) = (text, self.ws_index(id)) {
            self.workspaces[i].description = abromux_core::text::clean_description(&text);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Rename group `group` in its header.
    fn start_group_rename(&mut self, group: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.groups.iter().find(|g| g.id == group) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(g.name.clone()));
        cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let name = one_line(&input.read(cx).value());
                    if let Some(g) = this.groups.iter_mut().find(|g| g.id == group)
                        && !name.is_empty()
                    {
                        g.name = name;
                    }
                    this.renaming_group = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.renaming_group = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        focus_selected(&input, window, cx);
        self.renaming_group = Some((group, input));
        cx.notify();
    }

    // ---- menus ----------------------------------------------------------

    fn color_menu(
        menu: PopupMenu,
        current: Option<u32>,
        set: impl Fn(Option<u32>, &mut Window, &mut App) + Clone + 'static,
        cx: &App,
    ) -> PopupMenu {
        let colors = cx.global::<Settings>().workspace_colors.colors.clone();
        let mut menu = menu;
        for (name, c) in colors {
            let set = set.clone();
            menu = menu.item(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().size(px(10.)).rounded_full().bg(rgb(c)))
                        .child(name.clone())
                })
                .checked(current == Some(c))
                .on_click(move |_, window, cx| set(Some(c), window, cx)),
            );
        }
        menu.separator().item(
            PopupMenuItem::new("No Color")
                .disabled(current.is_none())
                .on_click(move |_, window, cx| set(None, window, cx)),
        )
    }

    fn workspace_menu(
        this: WeakEntity<Self>,
        id: usize,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(app) = this.upgrade() else {
            return menu;
        };
        let app = app.read(cx);
        let Some(index) = app.ws_index(id) else {
            return menu;
        };
        let ws = &app.workspaces[index];
        let (color, group, described) = (ws.color, ws.group, ws.description.is_some());
        let unread = app.ws_unread(ws);
        let has_folder = ws
            .home
            .as_deref()
            .is_some_and(abromux_core::folder::is_folder);
        let is_worktree = ws.worktree.is_some();
        let has_jira = is_worktree && app.effective_jira_key(ws, cx).is_some();
        let has_mr = is_worktree && app.effective_mr_key(ws, cx).is_some();
        let n = app.workspaces.len();
        let groups: Vec<(usize, String)> =
            app.groups.iter().map(|g| (g.id, g.name.clone())).collect();
        // Every action looks the workspace up again by id: the list may
        // have changed since the menu opened.
        let act = |f: fn(&mut AbroMux, usize, &mut Window, &mut Context<AbroMux>)| {
            let this = this.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    if let Some(i) = this.ws_index(id) {
                        f(this, i, window, cx);
                    }
                })
                .ok();
            }
        };
        let set_color = {
            let this = this.clone();
            move |c: Option<u32>, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    if let Some(i) = this.ws_index(id) {
                        this.workspaces[i].color = c;
                        cx.notify();
                    }
                })
                .ok();
            }
        };
        let groups_menu = {
            let this = this.clone();
            move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let join = |g: Option<usize>| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            if let Some(i) = this.ws_index(id) {
                                this.set_group(i, g, cx);
                            }
                        })
                        .ok();
                    }
                };
                let make = {
                    let this = this.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            if let Some(i) = this.ws_index(id) {
                                this.new_group_and_rename(i, window, cx);
                            }
                        })
                        .ok();
                    }
                };
                menu = menu.item(PopupMenuItem::new("New Group").on_click(make));
                if !groups.is_empty() {
                    menu = menu.separator();
                }
                for (gid, name) in &groups {
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(group == Some(*gid))
                            .on_click(join(Some(*gid))),
                    );
                }
                if group.is_some() {
                    menu = menu
                        .separator()
                        .item(PopupMenuItem::new("Remove from Group").on_click(join(None)));
                }
                menu
            }
        };
        menu.item(
            PopupMenuItem::new("Rename…").on_click(act(|t, i, w, cx| t.start_rename(i, w, cx))),
        )
        .item(
            PopupMenuItem::new(if described {
                "Edit Description…"
            } else {
                "Add Description…"
            })
            .on_click(act(|t, i, w, cx| t.start_describe(i, w, cx))),
        )
        .when(described, |m| {
            m.item(
                PopupMenuItem::new("Clear Description").on_click(act(|t, i, _, cx| {
                    t.workspaces[i].description = None;
                    cx.notify();
                })),
            )
        })
        .submenu("Color", window, cx, move |m, _, cx| {
            Self::color_menu(m, color, set_color.clone(), cx)
        })
        .submenu("Group", window, cx, groups_menu)
        .item(
            PopupMenuItem::new(if unread {
                "Mark as Read"
            } else {
                "Mark as Unread"
            })
            .on_click(act(|t, i, _, cx| t.toggle_workspace_unread(i, cx))),
        )
        .item(
            PopupMenuItem::new("Open in Editor")
                .on_click(act(|t, i, w, cx| t.open_workspace_in_editor(i, w, cx))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Move Up")
                .disabled(index == 0)
                .on_click(act(|t, i, _, cx| t.nudge_workspace(i, false, cx))),
        )
        .item(
            PopupMenuItem::new("Move Down")
                .disabled(index + 1 == n)
                .on_click(act(|t, i, _, cx| t.nudge_workspace(i, true, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Top")
                .disabled(index == 0)
                .on_click(act(|t, i, _, cx| t.workspace_to_top(i, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Bottom")
                .disabled(index + 1 == n)
                .on_click(act(|t, i, _, cx| t.workspace_to_bottom(i, cx))),
        )
        .when(is_worktree, |m| {
            m.separator()
                .item(
                    PopupMenuItem::new(if has_jira {
                        "Change Jira Ticket…"
                    } else {
                        "Link Jira Ticket…"
                    })
                    .on_click(act(|t, i, w, cx| t.prompt_link_jira(i, w, cx))),
                )
                .when(has_jira, |m| {
                    m.item(
                        PopupMenuItem::new("Unlink Jira Ticket").on_click(act(|t, i, _, cx| {
                            t.workspaces[i].jira_key = Some(String::new());
                            t.sync_jira_watched(cx);
                            cx.notify();
                        })),
                    )
                })
                .item(
                    PopupMenuItem::new(if has_mr {
                        "Change Merge Request…"
                    } else {
                        "Link Merge Request…"
                    })
                    .on_click(act(|t, i, w, cx| t.prompt_link_mr(i, w, cx))),
                )
                .when(has_mr, |m| {
                    m.item(
                        PopupMenuItem::new("Unlink Merge Request").on_click(act(|t, i, _, cx| {
                            t.workspaces[i].mr_key = Some(String::new());
                            t.sync_jira_watched(cx);
                            cx.notify();
                        })),
                    )
                })
                .item(
                    PopupMenuItem::new("Refresh Jira & MR Status").on_click(act(|t, _, _, cx| {
                        crate::jira::store(cx).update(cx, |s, cx| s.refresh_now(cx));
                        t.sync_mr_workspaces(cx);
                        t.sync_jira_watched(cx);
                        cx.notify();
                    })),
                )
        })
        .separator()
        .when(has_folder, |m| {
            m.item(
                PopupMenuItem::new("Clean Up and Delete Folder…")
                    .on_click(act(|t, i, w, cx| t.clean_up_folder_or_say(i, w, cx))),
            )
        })
        .item(
            PopupMenuItem::new("Close Workspace")
                .on_click(act(|t, i, w, cx| t.request_close_workspace(i, w, cx))),
        )
        .item(
            PopupMenuItem::new("Close Other Workspaces")
                .disabled(n == 1)
                .on_click(act(|t, i, w, cx| t.close_others(i, w, cx))),
        )
    }

    fn group_menu(
        this: WeakEntity<Self>,
        gid: usize,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(app) = this.upgrade() else {
            return menu;
        };
        let Some(g) = app.read(cx).groups.iter().find(|g| g.id == gid) else {
            return menu;
        };
        let (color, collapsed) = (g.color, g.collapsed);
        let (up, down) = {
            let app = app.read(cx);
            workspace::group_can_move(&app.workspaces, &app.groups, gid)
        };
        let act = |f: fn(&mut AbroMux, usize, &mut Window, &mut Context<AbroMux>)| {
            let this = this.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| f(this, gid, window, cx)).ok();
            }
        };
        let set_color = {
            let this = this.clone();
            move |c: Option<u32>, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    if let Some(g) = this.groups.iter_mut().find(|g| g.id == gid) {
                        g.color = c;
                        cx.notify();
                    }
                })
                .ok();
            }
        };
        menu.item(
            PopupMenuItem::new("New Workspace in Group")
                .on_click(act(|t, g, w, cx| t.new_workspace_in_group(g, w, cx))),
        )
        .item(
            PopupMenuItem::new("Rename Group…")
                .on_click(act(|t, g, w, cx| t.start_group_rename(g, w, cx))),
        )
        .submenu("Color", window, cx, move |m, _, cx| {
            Self::color_menu(m, color, set_color.clone(), cx)
        })
        .item(
            PopupMenuItem::new(if collapsed { "Expand" } else { "Collapse" })
                .on_click(act(|t, g, _, cx| t.toggle_group(g, cx))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Move Up")
                .disabled(!up)
                .on_click(act(|t, g, _, cx| t.move_group(g, GroupMove::Up, cx))),
        )
        .item(
            PopupMenuItem::new("Move Down")
                .disabled(!down)
                .on_click(act(|t, g, _, cx| t.move_group(g, GroupMove::Down, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Top")
                .disabled(!up)
                .on_click(act(|t, g, _, cx| t.move_group(g, GroupMove::Top, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Bottom")
                .disabled(!down)
                .on_click(act(|t, g, _, cx| t.move_group(g, GroupMove::Bottom, cx))),
        )
        .separator()
        .item(PopupMenuItem::new("Ungroup").on_click(act(|t, g, _, cx| t.ungroup(g, cx))))
        .item(
            PopupMenuItem::new("Close Workspaces in Group")
                .on_click(act(|t, g, w, cx| t.close_group(g, w, cx))),
        )
    }

    /// Close every workspace but `index`.
    pub(crate) fn close_others(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(keep) = self.workspaces.get(index).map(|w| w.id) else {
            return;
        };
        let ids: Vec<usize> = self
            .workspaces
            .iter()
            .map(|w| w.id)
            .filter(|&id| id != keep)
            .collect();
        for id in ids {
            if let Some(i) = self.ws_index(id) {
                self.close_workspace(i, window, cx);
            }
        }
    }

    fn close_group(&mut self, group: usize, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<usize> = self
            .workspaces
            .iter()
            .filter(|w| w.group == Some(group))
            .map(|w| w.id)
            .collect();
        for id in ids {
            if let Some(i) = self.ws_index(id) {
                self.close_workspace(i, window, cx);
            }
        }
    }

    // ---- rendering ------------------------------------------------------

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = vec![];
        // The selected workspace's row, to scroll into view when asked.
        let mut active_row = None;
        let mut prev_group = None;
        for (i, ws) in self.workspaces.iter().enumerate() {
            if ws.group != prev_group
                && let Some(g) = ws
                    .group
                    .and_then(|g| self.groups.iter().find(|x| x.id == g))
            {
                rows.push(self.render_group_header(g, cx));
            }
            prev_group = ws.group;
            let folded = ws
                .group
                .and_then(|g| self.groups.iter().find(|x| x.id == g))
                .is_some_and(|g| g.collapsed);
            // A folded group still shows its selected workspace. Its other
            // rows shrink away as it folds and grow back as it unfolds.
            let fold = ws
                .group
                .and_then(|g| self.anim.folding.get(&g).copied())
                .filter(|_| i != self.active);
            if !folded || i == self.active || fold.is_some() {
                let row = self.render_workspace_row(i, ws, cx);
                let (id, heights) = (ws.id, self.anim.row_heights.clone());
                let measured = {
                    let heights = heights.clone();
                    div()
                        .flex_none()
                        .relative()
                        .child(
                            canvas(
                                move |b, _, _| {
                                    heights.borrow_mut().insert(id, b.size.height);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(row)
                };
                rows.push(match fold {
                    Some((folding, n, m)) => {
                        let shown = move |t: f32| if folding { 1. - t } else { t };
                        let key = ElementId::Name(format!("fold-{n}-{id}").into());
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(measured)
                            .with_animation(key, m.animation(), move |d, t| {
                                let p = shown(t);
                                // First frame of a group that started collapsed:
                                // hide at 0px while `measured` records its height
                                // for the next frame.
                                match heights.borrow().get(&id).copied() {
                                    Some(h) => d.h(h * p).mt(px(-2. * (1. - p))).opacity(p),
                                    None if !folding => d.h(px(0.)).mt(px(-2.)).opacity(0.),
                                    None => d.opacity(p),
                                }
                            })
                            .into_any_element()
                    }
                    None => measured.into_any_element(),
                });
            }
            if i == self.active {
                active_row = Some(rows.len() - 1);
                if let Some(links) = self.render_links(i, cx) {
                    // A group dropped on the pinned links lands as if on
                    // their workspace's row.
                    let id = ws.id;
                    rows.push(
                        div()
                            .id(("ws-links", id))
                            .rounded(px(6.))
                            .drag_over::<DraggedGroup>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                            .on_drop(cx.listener(move |this, d: &DraggedGroup, _, cx| {
                                if let Some(onto) = this.ws_index(id) {
                                    this.drop_group(d.id, onto, cx);
                                }
                            }))
                            .child(links)
                            .into_any_element(),
                    );
                }
            }
        }
        if let Some(row) = active_row
            && self.reveal_active.take()
        {
            self.sidebar_scroll.scroll_to_item(row);
        }

        let s = cx.global::<Settings>();
        let tint = s.sidebar_appearance.tint_color.map(|c| Rgba {
            a: c.a * s.sidebar_appearance.tint_opacity,
            ..c
        });
        div()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .relative()
            .bg(rgba(pal().sidebar_bg))
            .border_r_1()
            .border_color(rgb(pal().border))
            .when_some(tint, |d, t| d.child(div().absolute().inset_0().bg(t)))
            .child(
                // Titlebar row: traffic lights live on the left.
                div()
                    .h(px(TITLEBAR_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .pr(px(10.))
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        titlebar::drag_or_zoom(ev, window)
                    })
                    // A group or workspace dropped above the first row goes
                    // to the top of the list.
                    .drag_over::<DraggedGroup>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                    .on_drop(cx.listener(|this, d: &DraggedGroup, _, cx| {
                        this.move_group(d.id, GroupMove::Top, cx);
                    }))
                    .on_drag_move(cx.listener(
                        |this, ev: &DragMoveEvent<DraggedWorkspace>, _, cx| {
                            if ev.bounds.contains(&ev.event.position) && this.ws_drop.is_some() {
                                this.ws_drop = None;
                                cx.notify();
                            }
                        },
                    ))
                    .drag_over::<DraggedWorkspace>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                    .on_drop(cx.listener(|this, d: &DraggedWorkspace, _, cx| {
                        this.ws_drop = None;
                        if let Some(from) = this.ws_index(d.id) {
                            this.rearrange(cx, |ws, groups| {
                                workspace::move_workspace(ws, groups, from, 0, None)
                            });
                        }
                    }))
                    // Hide while sliding out (the pane titlebar already shows
                    // them, and these would pass under the traffic lights);
                    // fade in on macOS as they clear the traffic lights.
                    .when(self.sidebar, |d| {
                        let buttons = div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(self.titlebar_buttons(cx));
                        let w = self.sidebar_width;
                        match self.anim.sidebar {
                            Some((true, n, m)) if abromux_platform::MACOS => {
                                d.child(buttons.with_animation(
                                    ("sidebar-buttons-in", n),
                                    m.animation(),
                                    move |d, t| d.opacity(((w * t - 150.) / 30.).clamp(0., 1.)),
                                ))
                            }
                            _ => d.child(buttons),
                        }
                    }),
            )
            .when(self.activity_open, |d| d.child(self.render_activity(cx)))
            .when(!self.activity_open, |d| {
                d.child(
                    div()
                        .id("workspaces")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.sidebar_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .pb_2()
                        .children(rows)
                        // The space below the last row: a group or workspace
                        // dropped here goes to the end of the list, and a tab
                        // dropped here becomes a new workspace.
                        .child(
                            div()
                                .id("sidebar-end")
                                .flex_1()
                                .min_h(px(24.))
                                .mx(px(8.))
                                .rounded(px(6.))
                                .when(self.tab_over_new_ws && cx.has_active_drag(), |d| {
                                    d.min_h(px(36.))
                                        .flex()
                                        .justify_center()
                                        .pt(px(10.))
                                        .border_1()
                                        .border_dashed()
                                        .border_color(rgb(pal().accent))
                                        .text_size(px(12.))
                                        .text_color(rgb(pal().text))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .h(px(16.))
                                                .child(
                                                    icon("plus")
                                                        .size(px(12.))
                                                        .text_color(rgb(pal().accent)),
                                                )
                                                .child("New workspace"),
                                        )
                                })
                                .on_drag_move(cx.listener(
                                    |this, ev: &DragMoveEvent<crate::DraggedTab>, _, cx| {
                                        let over = ev.bounds.contains(&ev.event.position);
                                        if this.tab_over_new_ws != over {
                                            this.tab_over_new_ws = over;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .drag_over::<crate::DraggedTab>(|d, _, _, _| {
                                    d.bg(rgba(pal().drop_tint))
                                })
                                .on_drop(cx.listener(|this, d: &crate::DraggedTab, window, cx| {
                                    this.tab_over_new_ws = false;
                                    this.tab_drop = None;
                                    if let Err(e) =
                                        this.tab_to_new_workspace(d.sid, None, true, window, cx)
                                    {
                                        window.push_notification(
                                            Notification::warning(e.to_string()),
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                }))
                                .drag_over::<DraggedGroup>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
                                .on_drop(cx.listener(|this, d: &DraggedGroup, _, cx| {
                                    this.move_group(d.id, GroupMove::Bottom, cx);
                                }))
                                .on_drag_move(cx.listener(
                                    |this, ev: &DragMoveEvent<DraggedWorkspace>, _, cx| {
                                        if ev.bounds.contains(&ev.event.position)
                                            && this.ws_drop.is_some()
                                        {
                                            this.ws_drop = None;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .drag_over::<DraggedWorkspace>(|d, _, _, _| {
                                    d.bg(rgba(pal().drop_tint))
                                })
                                .on_drop(cx.listener(|this, d: &DraggedWorkspace, _, cx| {
                                    this.ws_drop = None;
                                    if let Some(from) = this.ws_index(d.id) {
                                        this.drop_workspace_at_end(from, cx);
                                    }
                                })),
                        ),
                )
            })
            // What's waiting on you, across workspaces (attention.rs).
            .when(
                !self.activity_open && cx.global::<Settings>().sidebar.show_attention_tray,
                |d| d.children(self.render_attention_tray(cx)),
            )
            // The update pill, while there's an update to tell about (update.rs).
            .children(crate::update_view::pill(cx).map(|p| {
                div()
                    .flex_none()
                    .flex()
                    .px(px(8.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(rgb(pal().border))
                    .child(p)
            }))
            .child(
                // Drag the right edge to resize; double-click resets.
                div()
                    .id("sidebar-edge")
                    .absolute()
                    .top_0()
                    .right_0()
                    .w(px(6.))
                    .h_full()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            if ev.click_count >= 2 {
                                this.sidebar_width = SIDEBAR_WIDTH;
                                cx.notify();
                            } else {
                                this.resizing_sidebar = true;
                            }
                            cx.stop_propagation();
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_group_header(&self, g: &Group, cx: &mut Context<Self>) -> AnyElement {
        let gid = g.id;
        let drop_above = self.ws_drop.is_some_and(|(t, after)| {
            !after
                && cx.has_active_drag()
                && self
                    .workspaces
                    .iter()
                    .find(|w| w.group == Some(gid))
                    .map(|w| w.id)
                    == Some(t)
        });
        let z = cx.global::<Settings>().sidebar.font_size / 12.5;
        let count = self
            .workspaces
            .iter()
            .filter(|w| w.group == Some(gid))
            .count();
        let unread = self
            .workspaces
            .iter()
            .filter(|w| w.group == Some(gid))
            .any(|w| self.ws_unread(w));
        let group: SharedString = format!("group-{gid}").into();
        let this = cx.entity().downgrade();
        let renaming = self
            .renaming_group
            .as_ref()
            .filter(|(id, _)| *id == gid)
            .map(|(_, input)| input.clone());
        div()
            .id(("group", gid))
            .group(group.clone())
            .relative()
            .mx(px(8.))
            .mt(px(6.))
            // Dropping above the group's first workspace lands outside the
            // group, so the line shows above its header.
            .when(drop_above, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .right(px(4.))
                        .top(px(-4.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(rgb(pal().accent_bright)),
                )
            })
            .px(px(6.))
            .py(px(4.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .text_size(px(11. * z))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(g.color.map_or(rgb(pal().muted), rgb))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                this.set_hover(HoverRow::Group(gid), *on, cx)
            }))
            .child(
                self.hover_fades
                    .apply(HoverRow::Group(gid), "group-hover-bg", hover_tint(6.)),
            )
            // On release, not press, so dragging the header doesn't fold
            // or unfold it (a drag cancels the click).
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_group(gid, cx);
            }))
            .on_drag(
                DraggedGroup {
                    id: gid,
                    name: g.name.clone().into(),
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
            .drag_over::<DraggedWorkspace>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
            .on_drop(cx.listener(move |this, d: &DraggedWorkspace, _, cx| {
                if let Some(from) = this.ws_index(d.id) {
                    this.drop_on_group(from, gid, cx);
                }
            }))
            .drag_over::<DraggedGroup>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
            .on_drop(cx.listener(move |this, d: &DraggedGroup, _, cx| {
                if let Some((start, _)) = group_span(&this.workspaces, gid) {
                    this.drop_group(d.id, start, cx);
                }
            }))
            .child(
                icon(if g.collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                })
                .size(px(10. * z))
                .text_color(rgb(pal().muted)),
            )
            .child(match renaming {
                Some(input) => div()
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgba(pal().field_bg))
                    .border_1()
                    .border_color(rgba(pal().field_border))
                    .text_color(rgb(pal().text))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, select_all_on_double_click)
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.renaming_group = None;
                            this.focus_active(window, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .text_size(px(11. * z))
                            .h_full()
                            .px_0()
                            .py_0(),
                    )
                    .into_any_element(),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(g.name.to_uppercase())
                    .into_any_element(),
            })
            .when(g.collapsed && unread, |d| {
                d.child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(rgb(pal().accent_bright)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(pal().muted))
                    .font_weight(FontWeight::NORMAL)
                    .child(count.to_string()),
            )
            .child(
                self.hover_fades.apply(
                    HoverRow::Group(gid),
                    "group-new-fade",
                    div()
                        .id(("group-new", gid))
                        .flex_none()
                        .rounded(px(4.))
                        .p(px(2.))
                        .hover(|s| s.bg(tint(0x22)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.new_workspace_in_group(gid, window, cx)
                        }))
                        .child(icon("plus").size(px(11. * z)).text_color(rgb(pal().muted))),
                ),
            )
            .context_menu(move |menu, window, cx| {
                crate::browser::track_menu(window, cx);
                Self::group_menu(this.clone(), gid, menu, window, cx)
            })
            .with_own_id(("group-menu", gid))
    }

    /// A workspace row's ✕, shown while the pointer is over the row.
    fn close_button(&self, id: usize, z: f32, color: Rgba, cx: &mut Context<Self>) -> AnyElement {
        let button = div()
            .id(("ws-close", id))
            .flex_none()
            .rounded(px(4.))
            .p(px(2.))
            .hover(|s| s.bg(tint(0x22)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(i) = this.ws_index(id) {
                    this.request_close_workspace(i, window, cx)
                }
            }))
            .child(icon("x").size(px(11. * z)).text_color(color));
        self.hover_fades
            .apply(HoverRow::Workspace(id), "ws-close-fade", button)
    }

    fn render_workspace_row(&self, i: usize, ws: &Workspace, cx: &mut Context<Self>) -> AnyElement {
        let settings = cx.global::<Settings>();
        let sb = settings.sidebar.clone();
        let colors_selection = settings.workspace_colors.selection_color;
        let solid = settings.workspace_colors.indicator_style == IndicatorStyle::SolidFill;
        let unselected_fill_opacity = settings.workspace_colors.unselected_fill_opacity;
        let z = sb.font_size / 12.5;
        let details = !sb.hide_all_details;
        let active = i == self.active;
        let name = ws.name(cx);
        let claude_running = ws.claude_running(cx);
        let working = self.ws_working(ws);
        // The selected workspace's pinned list marks the tab on screen, so
        // a focused pinned tab isn't named here too (and the row keeps its
        // height going from one to another).
        let subtitle = ws
            .focused_surface()
            .filter(|s| !(active && self.is_listed_tab(i, s, cx)))
            .map(|s| s.title(cx))
            .unwrap_or_default();
        let cwd = ws.cwd(cx);
        let local_cwd = ws.local_cwd(cx);
        // A workspace folder shows the repos checked out in it, not its
        // `~/.abromux/ws/…` path. Only a folder on this machine has a branch
        // to look up here.
        let checkouts: Vec<String> = ws
            .home
            .as_deref()
            .map(crate::gitlab::checkout_names)
            .unwrap_or_default();
        let (branch, path) = if let Some(wt) = &ws.worktree {
            let label = match self.git_head(&wt.path) {
                Some(crate::workspace::Head::Branch(b)) => b,
                Some(crate::workspace::Head::Detached(_)) | None => format!("@ {}", wt.base_ref),
            };
            let repo = (name != wt.repo_name).then(|| wt.repo_name.clone());
            (Some(label), repo)
        } else {
            let branch = local_cwd.as_deref().and_then(|c| self.branch(c));
            let path = if ws.home.is_some() && !checkouts.is_empty() {
                Some(if checkouts.len() == 1 {
                    checkouts[0].clone()
                } else {
                    format!("{} +{}", checkouts[0], checkouts.len() - 1)
                })
            } else if ws.home.is_some() {
                // Workspace folder with no checkouts yet: skip redundant `~/.ab...`.
                None
            } else {
                cwd.as_deref()
                    .map(|c| short_path(c, sb.path_last_segment_only))
            };
            (branch, path)
        };
        let worktree_links = if details && ws.worktree.is_some() {
            (
                self.effective_jira_key(ws, cx),
                self.effective_mr_key(ws, cx),
            )
        } else {
            (None, None)
        };
        let meta: Vec<(bool, String)> = match (&branch, &path) {
            (Some(b), Some(p)) if sb.stack_branch_directory => {
                vec![(true, b.clone()), (false, p.clone())]
            }
            (Some(b), Some(p)) => vec![(true, format!("{b} • {p}"))],
            (Some(b), None) => vec![(true, b.clone())],
            (None, Some(p)) => vec![(false, p.clone())],
            (None, None) => vec![],
        };

        // The selected row's fill: the config's, else accent. With
        // `solidFill` a colored workspace is its own color, faded when not
        // selected.
        let selection = sb
            .selection_color
            .or(colors_selection)
            .unwrap_or(rgb(pal().accent));
        let bg = match (ws.color, solid, active) {
            (Some(c), true, true) => Some(rgb(c)),
            (Some(c), true, false) => Some(Rgba {
                a: unselected_fill_opacity,
                ..rgb(c)
            }),
            (_, _, true) => Some(selection),
            _ => None,
        };
        let filled = bg.is_some();
        let fg = if filled {
            rgb(0xffffff)
        } else {
            rgb(pal().text)
        };
        let sub = if filled {
            rgba(0xffffffc0)
        } else {
            rgb(pal().muted)
        };
        let rail = ws.color.filter(|_| !solid);

        let renaming = self
            .renaming
            .as_ref()
            .filter(|(id, _)| *id == ws.id)
            .map(|(_, input)| input.clone());
        let describing = self
            .describing
            .as_ref()
            .filter(|(id, _)| *id == ws.id)
            .map(|(_, input)| input.clone());
        let is_renaming = renaming.is_some();
        let group: SharedString = format!("ws-{}", ws.id).into();
        let hint =
            shortcut_digit(i, self.workspaces.len()).filter(|_| self.hints == Some(Hints::Command));
        // An agent's notification shows on its status pill instead
        // (`render_ws_status`), when that pill is shown.
        let on_pill = self.latest_unread(ws).is_some_and(|n| {
            sb.show_custom_metadata
                && ws
                    .status
                    .iter()
                    .any(|s| s.owner == Some(n.surface) && crate::status::show_pill(s))
        });
        let latest = self
            .latest_unread(ws)
            .map(|n| n.text())
            .filter(|_| details && sb.show_notification_message && !on_pill);
        // A notification, or a tab marked unread by hand.
        let dot = self.ws_unread(ws);
        let status = details
            .then(|| self.render_ws_status(ws, filled, &sb, cx))
            .flatten();
        // A workspace on another machine says which.
        let host = ws.host.as_deref().map(crate::servers::label);
        // Its server can't be reached now: it shows faded, until it can.
        let away = ws
            .host
            .as_deref()
            .and_then(crate::control_link::host_up)
            .is_some_and(|up| !up);
        let description: Vec<String> = ws
            .description
            .as_deref()
            .filter(|_| details && sb.show_workspace_description && describing.is_none())
            .map(|d| {
                d.lines()
                    .take(DESCRIPTION_LINES)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let id = ws.id;
        let this = cx.entity().downgrade();
        // Above a group's first workspace, the header draws the line.
        let first_of_group =
            ws.group.is_some() && (i == 0 || self.workspaces[i - 1].group != ws.group);
        let drop_line = self
            .ws_drop
            .filter(|(t, after)| *t == id && cx.has_active_drag() && (*after || !first_of_group))
            .map(|(_, after)| after);

        div()
            .id(("ws", ws.id))
            .group(group.clone())
            .relative()
            .when(away, |s| s.opacity(0.5))
            .mx(px(8.))
            // A group's workspaces sit in from its header.
            .when(ws.group.is_some(), |s| s.ml(px(GROUP_INDENT)))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .cursor_pointer()
            .when_some(bg, |s, bg| s.bg(bg))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                this.set_hover(HoverRow::Workspace(id), *on, cx)
            }))
            // A filled row keeps its fill under the mouse.
            .when(!filled, |s| {
                s.child(self.hover_fades.apply(
                    HoverRow::Workspace(id),
                    "ws-hover-bg",
                    hover_tint(7.),
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    if let Some(i) = this.ws_index(id) {
                        this.select_workspace(i, window, cx);
                    }
                }),
            )
            .on_drag(
                DraggedWorkspace {
                    id,
                    name: name.clone().into(),
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
            // Where it would land shows as a line between rows: above this
            // one over its top half, below it over the bottom half.
            .on_drag_move(
                cx.listener(move |this, ev: &DragMoveEvent<DraggedWorkspace>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) {
                        return;
                    }
                    let at = Some((id, ev.event.position.y > ev.bounds.center().y));
                    if this.ws_drop != at {
                        this.ws_drop = at;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(move |this, d: &DraggedWorkspace, _, cx| {
                let after = this
                    .ws_drop
                    .take()
                    .is_some_and(|(t, after)| t == id && after);
                if let (Some(from), Some(onto)) = (this.ws_index(d.id), this.ws_index(id)) {
                    this.drop_workspace(from, onto, after, cx);
                }
            }))
            .when_some(drop_line, |s, after| {
                s.child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .right(px(4.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(rgb(pal().accent_bright))
                        .map(|d| {
                            if after {
                                d.bottom(px(-2.))
                            } else {
                                d.top(px(-2.))
                            }
                        }),
                )
            })
            .drag_over::<DraggedGroup>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
            .on_drop(cx.listener(move |this, d: &DraggedGroup, _, cx| {
                if let Some(onto) = this.ws_index(id) {
                    this.drop_group(d.id, onto, cx);
                }
            }))
            // A tab dropped on a workspace moves into it.
            .drag_over::<crate::DraggedTab>(|d, _, _, _| d.bg(rgba(pal().drop_tint)))
            .on_drop(cx.listener(move |this, d: &crate::DraggedTab, window, cx| {
                this.drop_tab_on_workspace(d.sid, id, window, cx)
            }))
            .when_some(rail, |s, c| {
                s.child(
                    div()
                        .absolute()
                        .left(px(2.))
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(rgb(c)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(dot, |s| {
                        s.child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(pal().accent_bright)),
                        )
                    })
                    // White on a filled row, whose fill may be the same orange.
                    .when(claude_running && !is_renaming, |s| {
                        s.child(claude_spinner(px(13. * z)).when(filled, |d| d.text_color(fg)))
                    })
                    .child(match renaming {
                        // Edit in place: same font and line as the title, in a
                        // dark inset so it reads as a field on the accent row.
                        Some(input) => div()
                            .flex_1()
                            .min_w_0()
                            .h(px(TITLE_LINE * z))
                            .mx(px(-5.))
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .bg(rgba(pal().field_bg))
                            .border_1()
                            .border_color(rgba(pal().field_border))
                            .text_color(rgb(pal().text))
                            .font_weight(FontWeight::SEMIBOLD)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, select_all_on_double_click)
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                if ev.keystroke.key == "escape" {
                                    this.renaming = None;
                                    this.focus_active(window, cx);
                                    cx.notify();
                                }
                            }))
                            .child(
                                Input::new(&input)
                                    .appearance(false)
                                    .text_size(px(12.5 * z))
                                    .h_full()
                                    .px_0()
                                    .py_0(),
                            )
                            .into_any_element(),
                        None => div()
                            .flex_1()
                            .min_w_0()
                            .map(|d| {
                                if sb.wrap_workspace_titles {
                                    d
                                } else {
                                    d.overflow_hidden().whitespace_nowrap().text_ellipsis()
                                }
                            })
                            .text_size(px(12.5 * z))
                            .line_height(px(TITLE_LINE * z))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(name.clone())
                            .into_any_element(),
                    })
                    // The ✕ under the pointer; while something works, dots
                    // in its place otherwise. Only visibility changes on
                    // hover: gpui can't take a hover changing `display`.
                    .when(!is_renaming, |s| {
                        s.child(
                            div()
                                .relative()
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(self.close_button(id, z, sub, cx))
                                .when(working, |d| {
                                    d.child(
                                        self.hover_fades.apply_inverse(
                                            HoverRow::Workspace(id),
                                            "ws-dots-fade",
                                            div()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .right_0()
                                                .flex()
                                                .items_center()
                                                .child(crate::activity::working_dots(z, sub)),
                                        ),
                                    )
                                }),
                        )
                    }),
            )
            .children(describing.map(|input| {
                div()
                    .mt(px(3.))
                    .mx(px(-5.))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(rgba(pal().field_bg))
                    .border_1()
                    .border_color(rgba(pal().field_border))
                    .text_color(rgb(pal().text))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        let k = &ev.keystroke;
                        if k.key == "escape" {
                            this.finish_describe(None, window, cx);
                            cx.stop_propagation();
                        } else if k.key == "enter"
                            && let Some((_, input)) = &this.describing
                        {
                            input.update(cx, |i, cx| i.insert("\n", window, cx));
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .text_size(px(11. * z))
                            .px_0()
                            .py_0(),
                    )
            }))
            .when(!description.is_empty(), |s| {
                s.child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .flex_col()
                        .text_size(px(11. * z))
                        .text_color(match sb.workspace_description_color {
                            Some(c) if !filled => c,
                            _ => sub,
                        })
                        .children(
                            description
                                .into_iter()
                                .map(|l| div().min_w_0().line_clamp(2).child(l)),
                        ),
                )
            })
            .when_some(host, |s, host| {
                s.child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(11. * z))
                        .text_color(sub)
                        .child(icon("globe").size(px(10. * z)).text_color(sub))
                        .child(div().min_w_0().truncate().child(if away {
                            format!("{host} · can't reach it")
                        } else {
                            host
                        })),
                )
            })
            .when(
                details
                    && !subtitle.is_empty()
                    && subtitle != name
                    && Some(&subtitle) != cwd.as_ref().map(|c| tilde(c)).as_ref(),
                |s| {
                    s.child(
                        div()
                            .mt(px(2.))
                            .text_size(px(11. * z))
                            .text_color(sub)
                            .line_clamp(2)
                            .child(subtitle),
                    )
                },
            )
            .when_some(latest, |s, text| {
                let color = if filled {
                    rgb(0xffffff)
                } else {
                    rgb(pal().accent_bright)
                };
                // Pin the line height so the bell can be centred on the first
                // line, however many lines the text wraps to.
                let line = px(15. * z);
                s.child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .gap(px(4.))
                        .text_size(px(11. * z))
                        .line_height(line)
                        .text_color(color)
                        .child(
                            div()
                                .flex_none()
                                .h(line)
                                .flex()
                                .items_center()
                                .child(icon("bell").size(px(10. * z)).text_color(color)),
                        )
                        .child(div().flex_1().min_w_0().line_clamp(2).child(text)),
                )
            })
            .children(status)
            .when_some(hint, |s, d| {
                s.child(
                    hint_pill(crate::keymap::default_label(&format!("workspace{d}")))
                        .absolute()
                        .top(px(6.))
                        .right(px(8.)),
                )
            })
            .when(details && sb.show_branch_directory, |s| {
                s.children(meta.into_iter().map(|(is_branch, text)| {
                    div()
                        .mt(px(2.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(10.5 * z))
                        .text_color(sub)
                        .when(is_branch, |s| {
                            s.child(icon("git-branch").size(px(10. * z)).text_color(sub))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(mono_font())
                                .child(text),
                        )
                }))
            })
            .when_some(worktree_links.0, |s, jira_key| {
                let issue = crate::jira::store(cx).read(cx).issues.get(&jira_key).cloned();
                let tip: SharedString = issue
                    .as_ref()
                    .and_then(|iss| iss.summary.as_ref())
                    .map(|sum| format!("{jira_key}: {sum}"))
                    .unwrap_or_else(|| format!("Open {jira_key} in browser"))
                    .into();
                let badge = issue.map(|iss| {
                    let (bg_c, fg_c) = crate::jira::status_colors(iss.category, filled);
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(bg_c)
                        .text_size(px(10. * z))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg_c)
                        .child(iss.status)
                });
                let click_key = jira_key.clone();
                let icon_color = if filled { sub } else { rgb(0x2684ff) };
                s.child(
                    div()
                        .id(("ws-jira", id))
                        .mt(px(3.))
                        .px(px(4.))
                        .py(px(2.))
                        .mx(px(-4.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .cursor_pointer()
                        .hover(|d| {
                            d.bg(if filled {
                                rgba(0xffffff1a)
                            } else {
                                rgba(pal().hover)
                            })
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(wi) = this.ws_index(id) {
                                this.select_workspace(wi, window, cx);
                            }
                            this.open_jira_ticket(&click_key, window, cx);
                        }))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(icon("jira").size(px(10. * z)).text_color(icon_color))
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(mono_font())
                                        .text_size(px(10.5 * z))
                                        .text_color(fg)
                                        .child(jira_key),
                                ),
                        )
                        .children(badge),
                )
            })
            .when_some(worktree_links.1, |s, mr_key| {
                let st = crate::gitlab::store(cx).read(cx);
                let light = st.mrs.get(&mr_key).and_then(|m| m.light.as_ref()).cloned();
                let tip: SharedString = light
                    .as_ref()
                    .map(|l| format!("!{}: {}", mr_key.iid, l.title))
                    .unwrap_or_else(|| mr_key.reference())
                    .into();
                let right = light.map(|l| {
                    let dark = crate::theme::is_dark();
                    let (label, bg_c, fg_c): (&'static str, Rgba, Rgba) = if filled {
                        let lbl = if l.state == "merged" {
                            "Merged"
                        } else if l.state == "closed" {
                            "Closed"
                        } else if l.draft {
                            "Draft"
                        } else if l.approved == Some(true) {
                            "Approved"
                        } else {
                            "Open"
                        };
                        (lbl, rgba(0xffffff28), rgb(0xffffff))
                    } else if l.state == "merged" {
                        if dark {
                            ("Merged", rgba(0x64a7e92a), rgb(0x80bfff))
                        } else {
                            ("Merged", rgba(0xcbe2f9ff), rgb(0x0b5cad))
                        }
                    } else if l.state == "closed" {
                        if dark {
                            ("Closed", rgba(0xfc79882a), rgb(0xfc7988))
                        } else {
                            ("Closed", rgba(0xfdd4cdff), rgb(0xae1800))
                        }
                    } else if l.draft {
                        ("Draft", rgba(pal().hover), rgb(pal().muted))
                    } else if l.approved == Some(true) {
                        if dark {
                            ("Approved", rgba(0x35b5972a), rgb(0x5ed6b7))
                        } else {
                            ("Approved", rgba(0x1085481f), rgb(0x108548))
                        }
                    } else if dark {
                        ("Open", rgba(0x35b5971c), rgb(0x5ed6b7))
                    } else {
                        ("Open", rgba(0x10854814), rgb(0x108548))
                    };
                    let pipe = (l.state == "opened").then_some(l.pipeline).flatten().and_then(|p| {
                        let (ico, col) = match p.as_str() {
                            "success" => (
                                "check",
                                if filled {
                                    rgb(0xffffff)
                                } else if dark {
                                    rgb(0x35b597)
                                } else {
                                    rgb(0x108548)
                                },
                            ),
                            "failed" => (
                                "circle-x",
                                if filled {
                                    rgb(0xffffff)
                                } else if dark {
                                    rgb(0xfc7988)
                                } else {
                                    rgb(0xdd2b0e)
                                },
                            ),
                            "running" => (
                                "rotate-cw",
                                if filled {
                                    rgb(0xffffff)
                                } else if dark {
                                    rgb(0x63a6e9)
                                } else {
                                    rgb(0x1068bf)
                                },
                            ),
                            "pending" | "created" | "preparing" | "waiting_for_resource" | "scheduled" => (
                                "info",
                                if filled {
                                    rgb(0xffffff)
                                } else if dark {
                                    rgb(0xe9a03b)
                                } else {
                                    rgb(0xc17d10)
                                },
                            ),
                            _ => return None,
                        };
                        Some(icon(ico).size(px(10. * z)).text_color(col))
                    });
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .children(pipe)
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(bg_c)
                                .text_size(px(10. * z))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg_c)
                                .child(label),
                        )
                });
                let click_mr = mr_key.clone();
                let icon_color = if filled { sub } else { rgb(0xfc6d26) };
                s.child(
                    div()
                        .id(("ws-mr", id))
                        .mt(px(2.))
                        .px(px(4.))
                        .py(px(2.))
                        .mx(px(-4.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .cursor_pointer()
                        .hover(|d| {
                            d.bg(if filled {
                                rgba(0xffffff1a)
                            } else {
                                rgba(pal().hover)
                            })
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(wi) = this.ws_index(id) {
                                this.select_workspace(wi, window, cx);
                            }
                            this.open_worktree_mr(click_mr.clone(), window, cx);
                        }))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(icon("gitlab").size(px(10. * z)).text_color(icon_color))
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(mono_font())
                                        .text_size(px(10.5 * z))
                                        .text_color(fg)
                                        .child(format!("!{}", mr_key.iid)),
                                ),
                        )
                        .children(right),
                )
            })
            .context_menu(move |menu, window, cx| {
                crate::browser::track_menu(window, cx);
                Self::workspace_menu(this.clone(), id, menu, window, cx)
            })
            .with_own_id(("ws-menu", id))
    }
}

/// gpui-component names every context menu "context-menu", so sibling rows
/// would share one menu's state; a parent with its own id keeps them apart.
trait OwnId: IntoElement {
    fn with_own_id(self, id: impl Into<ElementId>) -> AnyElement {
        div().id(id).child(self).into_any_element()
    }
}

impl<E: IntoElement> OwnId for E {}

impl AbroMux {
    /// The selected workspace's pinned tabs, under its row in the sidebar.
    pub(crate) fn render_links(&self, wi: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = self.workspaces[wi].pinned_surfaces();
        if items.is_empty() || !cx.global::<Settings>().sidebar.show_links {
            return None;
        }
        let z = cx.global::<Settings>().sidebar.font_size / 12.5;
        let visible = self.visible_tabs(wi);
        let hints = self.hints == Some(Hints::Links);
        let ws = &self.workspaces[wi];
        let grouped = ws.group.is_some();
        let mut rows: Vec<AnyElement> = vec![];
        for (i, (tab, hidden)) in items.into_iter().enumerate() {
            let id = tab.entity_id();
            let shown = visible.contains(&id);
            let group: SharedString = format!("link-{i}").into();
            let fg = if shown {
                rgb(pal().text)
            } else {
                rgb(pal().muted)
            };
            // What a terminal reports of itself: an agent's state, say.
            let status = ws
                .status
                .iter()
                .find(|st| st.owner == Some(id))
                .map(|st| st.value.clone());
            let icon_name = tab.icon(cx);
            let tab_title = tab.title(cx);
            let tooltip: SharedString = if hidden {
                format!("{tab_title} (hidden)").into()
            } else {
                tab_title.clone().into()
            };
            rows.push(
                div()
                    .id(("link", i))
                    .group(group.clone())
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .h(px(22. * z))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(shown, |d| d.bg(rgba(pal().hover)))
                    .when(hidden, |d| d.opacity(0.75))
                    .hover(|d| d.bg(rgba(pal().hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_pinned(id, true, window, cx);
                    }))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    })
                    .child(icon(icon_name).size(px(12. * z)).text_color(fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11. * z))
                            .text_color(fg)
                            .child(tab_title),
                    )
                    .children(status.map(|st| {
                        div()
                            .flex_none()
                            .max_w(px(70. * z))
                            .truncate()
                            .text_size(px(10. * z))
                            .text_color(rgb(pal().muted))
                            .child(st)
                    }))
                    .when(hints && i < DIGITS, |d| {
                        d.child(hint_pill(crate::keymap::default_label(&format!(
                            "link{}",
                            i + 1
                        ))))
                    })
                    .when(!hints, |d| {
                        d.child(
                            div()
                                .id(("link-untrack", i))
                                .invisible()
                                .group_hover(group.clone(), |s| s.visible())
                                .flex_none()
                                .rounded(px(4.))
                                .p(px(2.))
                                .hover(|s| s.bg(tint(0x22)))
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(if hidden {
                                        "Close and unpin"
                                    } else {
                                        "Unpin"
                                    })
                                    .build(window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if hidden {
                                        this.request_close_and_unpin(id, window, cx)
                                    } else {
                                        this.unpin_tab(id, window, cx);
                                    }
                                    cx.stop_propagation();
                                }))
                                .child(icon("x").size(px(10. * z)).text_color(rgb(pal().muted))),
                        )
                    })
                    .into_any_element(),
            );
        }
        Some(
            div()
                .id("links")
                .mx(px(8.))
                .when(grouped, |d| d.ml(px(8. + 18.)))
                .pl(px(10.))
                .pb(px(4.))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element(),
        )
    }
}

/// A row's hover tint, under its content, so it can fade.
fn hover_tint(radius: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .right_0()
        .rounded(px(radius))
        .bg(rgba(pal().hover))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's own `test` attribute would shadow the built-in.
    use super::{HoverFades, HoverRow, short_path};

    #[test]
    fn hover_fade_turns_back_from_where_it_was() {
        let row = HoverRow::Workspace(1);
        let mut fades = HoverFades::default();
        // Leaving a row that never faded in starts nothing.
        assert!(!fades.set(row, false));
        assert!(fades.set(row, true));
        // Still the same way: no new fade.
        assert!(!fades.set(row, true));
        std::thread::sleep(std::time::Duration::from_millis(20));
        let level = fades.rows[&row].level();
        assert!(level > 0. && level < 1., "{level}");
        // Leaving midway fades out from there, over a shorter time.
        assert!(fades.set(row, false));
        let out = fades.rows[&row];
        assert!((out.from - level).abs() < 0.05);
        assert!(out.duration() < super::HOVER_FADE);
    }

    #[test]
    fn paths() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(short_path(&format!("{home}/code/api"), false), "~/code/api");
        assert_eq!(short_path(&format!("{home}/code/api"), true), "…/api");
        assert_eq!(short_path(&format!("{home}/code"), true), "~/code");
        assert_eq!(short_path(&home, true), "~");
        assert_eq!(short_path("/usr/local/bin", true), "…/bin");
        assert_eq!(short_path("/tmp", true), "/tmp");
    }
}
