//! The sidebar: a row per workspace under group headers, in the order
//! you've dragged them into, each with its name, description, color, latest
//! notification, status and branch. Right-click a row or header for its
//! menu. What a row shows follows the config file's `sidebar` keys
//! (`settings::SidebarSettings`), cmux's names for the same things.

use crate::{
    AbroMux, Hints, SIDEBAR_WIDTH, TITLEBAR_H, focus_selected, hint_pill,
    motion::Motion,
    one_line,
    paths::tilde,
    pins::DIGITS,
    select_all_on_double_click,
    settings::{IndicatorStyle, Placement, Settings},
    shortcut_digit,
    theme::*,
    titlebar,
    workspace::{self, Group, Place, Row, Workspace},
};
use gpui::{prelude::*, *};
use gpui_component::{
    WindowExt,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    notification::Notification,
};
use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

/// How far what's in a group sits in from the group's header.
const GROUP_INDENT: f32 = 12.;
/// Groups nested deeper than this sit no further in, so rows keep room.
const MAX_INDENTS: usize = 8;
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

/// How far in from the sidebar's edge a row in `depth` groups sits.
fn indent(depth: usize) -> Pixels {
    px(8. + GROUP_INDENT * depth.min(MAX_INDENTS) as f32)
}

/// Near the list's top or bottom edge a drag scrolls it: how near.
const SCROLL_EDGE: f32 = 36.;
/// How long a drag rests on a folded group before it unfolds.
const SPRING_OPEN: Duration = Duration::from_millis(550);
/// How far sideways a drag goes to land one group further in or out.
const DEPTH_STEP: f32 = 18.;
/// The gap between the sidebar's rows.
const ROW_GAP: f32 = 2.;

/// A row the sidebar shows.
struct Shown {
    row: Row,
    /// How many group headers it sits under.
    depth: usize,
    /// The groups it's in, outermost first.
    path: Vec<usize>,
}

/// The rows as last laid out, to glide them to where they go next.
#[derive(Default)]
pub struct RowTops {
    rows: Vec<Row>,
    tops: HashMap<Row, f32>,
    /// A group was folding or unfolding, which moves the rows by itself.
    folding: bool,
    /// The row just let go: how far down the list and across it was.
    dropped: Option<(Row, Point<f32>)>,
    glide: Option<Glide>,
    count: usize,
}

/// Where everything was when a drag began, to put it back.
pub struct DragHome {
    workspaces: HashMap<usize, (Option<usize>, i64)>,
    groups: HashMap<usize, (Option<usize>, i64)>,
}

/// What a drag's pointer is over.
enum Aim {
    /// The row in hand, or somewhere it can't go: it stays where it is.
    Stay,
    To(Place),
    /// Still between the same rows, but further in or out.
    Sideways(Place),
}

/// Rows on their way to where they now are.
struct Glide {
    n: usize,
    at: Instant,
    motion: Motion,
    /// How far from its place each started; None for a new row, which
    /// fades in.
    from: HashMap<Row, Option<f32>>,
    /// The row just let go, and how far right of its place it was.
    dropped: Option<(Row, f32)>,
}

impl Glide {
    /// How far from its place `row` is now.
    fn offset(&self, row: Row) -> f32 {
        let from = self.from.get(&row).copied().flatten().unwrap_or(0.);
        from * (1. - self.motion.progress(self.at.elapsed()))
    }
}

impl RowTops {
    /// Take in `rows` with their `heights`, and start a glide if they moved.
    fn track(&mut self, rows: &[(Row, usize, f32)], folding: bool, motion: Option<Motion>) {
        let mut tops = HashMap::new();
        let mut y = 0.;
        for (row, _, h) in rows {
            tops.insert(*row, y);
            y += h + ROW_GAP;
        }
        let keys: Vec<Row> = rows.iter().map(|(r, ..)| *r).collect();
        if self
            .glide
            .as_ref()
            .is_some_and(|g| g.at.elapsed() > g.motion.duration)
        {
            self.glide = None;
        }
        let settled = !folding && !self.folding && !self.rows.is_empty();
        let dropped = self.dropped.take();
        if (keys != self.rows || dropped.is_some())
            && settled
            && let Some(motion) = motion
        {
            let from = tops
                .iter()
                .map(|(row, top)| {
                    let was = match dropped {
                        Some((r, at)) if r == *row => Some(at.y),
                        _ => self
                            .tops
                            .get(row)
                            .map(|t| t + self.glide.as_ref().map_or(0., |g| g.offset(*row))),
                    };
                    (*row, was.map(|w| w - top))
                })
                .collect();
            self.count += 1;
            self.glide = Some(Glide {
                n: self.count,
                at: Instant::now(),
                motion,
                from,
                dropped: dropped.and_then(|(row, at)| {
                    let depth = rows.iter().find(|r| r.0 == row)?.1;
                    Some((row, at.x - f32::from(indent(depth))))
                }),
            });
        }
        self.folding = folding;
        self.rows = keys;
        self.tops = tops;
    }
}

/// Rows the mouse is over or has just left.
#[derive(Default)]
pub struct HoverFades {
    rows: HashMap<Row, HoverFade>,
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
    fn set(&mut self, row: Row, on: bool) -> bool {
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
        row: Row,
        part: &'static str,
        el: E,
    ) -> AnyElement {
        self.fade(row, part, el, false)
    }

    /// `el` fading out as `row`'s hover look fades in, and back: what the
    /// hover look takes the place of.
    fn apply_inverse<E: IntoElement + Styled + 'static>(
        &self,
        row: Row,
        part: &'static str,
        el: E,
    ) -> AnyElement {
        self.fade(row, part, el, true)
    }

    fn fade<E: IntoElement + Styled + 'static>(
        &self,
        row: Row,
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
    fn set_hover(&mut self, row: Row, on: bool, cx: &mut Context<Self>) {
        if self.hover_fades.set(row, on) {
            cx.notify();
        }
    }
}

/// A workspace, or a group with all that's in it, being dragged.
#[derive(Clone)]
pub struct DraggedRow {
    row: Row,
    /// Where in the row it was taken hold of, known once the drag starts.
    grip: Rc<Cell<Point<Pixels>>>,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The sidebar draws the row itself under the pointer (`held_row`).
        Empty
    }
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
        let before: HashMap<usize, (Option<usize>, i64)> = self
            .workspaces
            .iter()
            .map(|w| (w.id, (w.group, w.rank)))
            .collect();
        let groups = self.groups.clone();
        self.rearrange(cx, f);
        let after = self.workspaces.iter().map(|w| w.id).collect();
        if dry {
            self.rearrange(cx, |ws, gs| {
                for w in ws.iter_mut() {
                    if let Some(b) = before.get(&w.id) {
                        (w.group, w.rank) = *b;
                    }
                }
                *gs = groups;
            });
        }
        after
    }

    /// Where a new workspace goes, given the selected one and the
    /// `newWorkspacePlacement` settings, or where `place_next` says.
    pub(crate) fn new_workspace_slot(&mut self, cx: &App) -> Place {
        if let Some(to) = self.place_next.take() {
            return to;
        }
        let s = cx.global::<Settings>();
        let Some(cur) = self.workspaces.get(self.active) else {
            return Place::Last(None);
        };
        let after = Place::After(Row::Workspace(cur.id));
        match cur.group {
            // Nothing new joins the cleanup group; outside it, it lands above.
            Some(g) if !self.groups.iter().any(|x| x.id == g && x.cleanup) => {
                match s.workspace_groups.new_workspace_placement {
                    Placement::Top => self
                        .workspaces
                        .iter()
                        .find(|w| w.group == Some(g))
                        .map_or(after, |w| Place::After(Row::Workspace(w.id))),
                    Placement::AfterCurrent => after,
                    Placement::End => Place::Last(Some(g)),
                }
            }
            group => match s.app.new_workspace_placement {
                Placement::Top => Place::First(None),
                Placement::AfterCurrent if group.is_none() => after,
                _ => Place::Last(None),
            },
        }
    }

    /// Move `row`, with all that's in it, to `to`. Returns whether it could
    /// (`workspace::fits`).
    pub(crate) fn place(&mut self, row: Row, to: Place, cx: &mut Context<Self>) -> bool {
        self.rearrange(cx, |ws, groups| workspace::place(ws, groups, row, to))
    }

    /// Unfold group `group` and those around it, so what's in it shows.
    pub(crate) fn unfold_group(&mut self, group: Option<usize>) {
        for id in workspace::group_path(&self.groups, group) {
            if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                g.collapsed = false;
            }
        }
    }

    /// Every group from the top of the sidebar down, with its
    /// [`group_label`](workspace::group_label).
    fn groups_listed(&self) -> Vec<(usize, String)> {
        workspace::tree(&self.workspaces, &self.groups)
            .into_iter()
            .filter_map(|(row, _)| match row {
                Row::Group(g) => Some((g, workspace::group_label(&self.groups, g))),
                Row::Workspace(_) => None,
            })
            .collect()
    }

    // ---- dragging rows --------------------------------------------------

    /// The rows on screen, top to bottom. A folded group still shows its
    /// selected workspace, under the last header that shows.
    fn shown_rows(&self) -> Vec<Shown> {
        let active = self.workspaces.get(self.active).map(|w| w.id);
        workspace::tree(&self.workspaces, &self.groups)
            .into_iter()
            .filter_map(|(row, depth)| {
                let parent = workspace::parent_of(&self.workspaces, &self.groups, row);
                let path = workspace::group_path(&self.groups, parent);
                let mut depth = depth;
                if self.folded_away(&path) {
                    let held = path.iter().any(|g| self.holds(Row::Group(*g)));
                    if held || !matches!(row, Row::Workspace(id) if Some(id) == active) {
                        return None;
                    }
                    depth = path.iter().position(|g| self.is_folded(*g))? + 1;
                }
                Some(Shown { row, depth, path })
            })
            .collect()
    }

    fn row_height(&self, row: Row) -> f32 {
        let heights = self.anim.row_heights.borrow();
        let like = |r: &Row| std::mem::discriminant(r) == std::mem::discriminant(&row);
        // One not drawn yet is about as tall as others of its kind.
        heights
            .get(&row)
            .or_else(|| heights.iter().find(|(r, _)| like(r)).map(|(_, h)| h))
            .map_or(28., |h| f32::from(*h))
    }

    /// Whether `row` is the one being dragged.
    fn holds(&self, row: Row) -> bool {
        self.drag_home.is_some() && self.drag_row == Some(row)
    }

    /// What the pointer at `at` asks for `dragged`, which shows where it
    /// would land. Over a group's header that's in the group, first; over a
    /// header's top edge or the top half of a workspace, above it; else
    /// below it, in the same group. Over the dragged row itself, sideways
    /// takes it into or out of the groups that end above it.
    fn aim(&self, dragged: Row, at: Point<Pixels>) -> Aim {
        let list = self.sidebar_scroll.bounds();
        if at.y < list.top() {
            return Aim::To(Place::First(None));
        }
        let mut y = f32::from(at.y - list.top() - self.sidebar_scroll.offset().y);
        let rows = self.shown_rows();
        let mut hit = None;
        for (i, r) in rows.iter().enumerate() {
            let h = self.row_height(r.row) + ROW_GAP;
            if y < h {
                hit = Some((i, y / h));
                break;
            }
            y -= h;
        }
        let Some((i, part)) = hit else {
            return Aim::To(Place::Last(None));
        };
        let r = &rows[i];
        let next = rows.get(i + 1);
        let to = match r.row {
            row if row == dragged => {
                let above = i.checked_sub(1).map(|i| &rows[i]);
                return match self.sideways(r, above, next, at) {
                    Some(to) if workspace::fits(&self.workspaces, &self.groups, dragged, to) => {
                        Aim::Sideways(to)
                    }
                    _ => Aim::Stay,
                };
            }
            Row::Group(_) if part < 0.25 => Place::Before(r.row),
            // A header with nothing showing under it has a bottom edge too.
            Row::Group(_) if part > 0.75 && next.is_none_or(|n| n.depth <= r.depth) => {
                Place::After(r.row)
            }
            Row::Group(g) => Place::First(Some(g)),
            Row::Workspace(_) if part < 0.5 => Place::Before(r.row),
            Row::Workspace(_) => Place::After(r.row),
        };
        if workspace::fits(&self.workspaces, &self.groups, dragged, to) {
            Aim::To(to)
        } else {
            Aim::Stay
        }
    }

    /// Where the dragged row `r`, between `above` and `below`, goes for how
    /// far sideways the pointer went since it got there; None to stay.
    fn sideways(
        &self,
        r: &Shown,
        above: Option<&Shown>,
        below: Option<&Shown>,
        at: Point<Pixels>,
    ) -> Option<Place> {
        let above = above?;
        let (from_x, from_depth) = self.drag_from?;
        let steps = (f32::from(at.x - from_x) / DEPTH_STEP).trunc() as i32;
        let open = matches!(above.row, Row::Group(g) if !self.is_folded(g));
        let deepest = above.depth + open as usize;
        let shallowest = below.map_or(0, |b| b.depth).min(deepest);
        let depth = (from_depth as i32 + steps).clamp(shallowest as i32, deepest as i32) as usize;
        if depth == r.depth {
            return None;
        }
        Some(match above.row {
            Row::Group(g) if depth > above.depth => Place::First(Some(g)),
            _ => match above.path.get(depth) {
                Some(&g) => Place::After(Row::Group(g)),
                None => Place::After(above.row),
            },
        })
    }

    /// The pointer moved to `at` with `row` in hand.
    fn drag_row_to(&mut self, held: &DraggedRow, at: Point<Pixels>, cx: &mut Context<Self>) {
        let row = held.row;
        if self.drag_home.is_none() {
            let groups = self.groups.iter();
            self.drag_home = Some(DragHome {
                workspaces: self
                    .workspaces
                    .iter()
                    .map(|w| (w.id, (w.group, w.rank)))
                    .collect(),
                groups: groups.map(|g| (g.id, (g.parent, g.rank))).collect(),
            });
            self.drag_row = Some(row);
            let depth = self.depth_of(row);
            self.drag_from = Some((at.x, depth));
            self.drag_grip = held.grip.get();
            self.drag_width = px(self.sidebar_width - 8.) - indent(depth);
        }
        self.drag_at = at;
        // It moves with the pointer.
        cx.notify();
        self.follow_drag(cx);
        self.scroll_for_drag(cx);
    }

    fn depth_of(&self, row: Row) -> usize {
        let parent = workspace::parent_of(&self.workspaces, &self.groups, row);
        workspace::group_path(&self.groups, parent).len()
    }

    /// Move the dragged row to where the pointer has it. Off the sidebar it
    /// goes back where it was; a folded group only lights up, and takes it in
    /// once it's dropped or the group unfolds.
    fn follow_drag(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.drag_row else {
            return;
        };
        if self.drag_at.x > px(self.sidebar_width) {
            self.set_row_drop(None, cx);
            self.drag_back(cx);
            return;
        }
        let aim = self.aim(row, self.drag_at);
        let (Aim::To(to) | Aim::Sideways(to)) = aim else {
            self.set_row_drop(None, cx);
            return;
        };
        let into = workspace::place_parent(&self.workspaces, &self.groups, to);
        let path = workspace::group_path(&self.groups, into);
        if path.iter().any(|g| self.is_folded(*g)) {
            self.set_row_drop(Some(to), cx);
            return;
        }
        self.set_row_drop(None, cx);
        let was = workspace::tree(&self.workspaces, &self.groups);
        self.place(row, to, cx);
        if matches!(aim, Aim::To(_)) && was != workspace::tree(&self.workspaces, &self.groups) {
            // Sideways counts from where it last moved up or down.
            self.drag_from = Some((self.drag_at.x, self.depth_of(row)));
        }
    }

    /// Put everything back where it was when the drag began.
    fn drag_back(&mut self, cx: &mut Context<Self>) {
        let Some(home) = &self.drag_home else {
            return;
        };
        let mut moved = false;
        for w in &mut self.workspaces {
            if let Some(&at) = home.workspaces.get(&w.id) {
                moved |= (w.group, w.rank) != at;
                (w.group, w.rank) = at;
            }
        }
        for g in &mut self.groups {
            if let Some(&at) = home.groups.get(&g.id) {
                moved |= (g.parent, g.rank) != at;
                (g.parent, g.rank) = at;
            }
        }
        if moved {
            self.rearrange(cx, |_, _| ());
        }
    }

    fn set_row_drop(&mut self, to: Option<Place>, cx: &mut Context<Self>) {
        if self.row_drop == to {
            return;
        }
        self.row_drop = to;
        self.spring += 1;
        cx.notify();
        // Resting on a folded group unfolds it.
        if let Some(Place::First(Some(g))) = to
            && self.is_folded(g)
        {
            let n = self.spring;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SPRING_OPEN).await;
                this.update(cx, |this, cx| {
                    if this.spring == n && cx.has_active_drag() {
                        this.unfold_group(Some(g));
                        this.follow_drag(cx);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Scroll the list while a drag is held near its top or bottom edge,
    /// faster the nearer it is.
    fn scroll_for_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag_scrolling || self.drag_scroll_step() == 0. {
            return;
        }
        self.drag_scrolling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let more = this.update(cx, |this, cx| {
                    let step = this.drag_scroll_step();
                    if step == 0. || !cx.has_active_drag() {
                        this.drag_scrolling = false;
                        return false;
                    }
                    let mut to = this.sidebar_scroll.offset();
                    to.y = (to.y + px(step))
                        .min(px(0.))
                        .max(-this.sidebar_scroll.max_offset().height);
                    this.sidebar_scroll.set_offset(to);
                    this.follow_drag(cx);
                    cx.notify();
                    true
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn drag_scroll_step(&self) -> f32 {
        let list = self.sidebar_scroll.bounds();
        let at = self.drag_at;
        if at.x > px(self.sidebar_width) {
            return 0.;
        }
        let up = SCROLL_EDGE - f32::from(at.y - list.top());
        let down = SCROLL_EDGE - f32::from(list.bottom() - at.y);
        let y = self.sidebar_scroll.offset().y;
        let speed = |d: f32| (d / SCROLL_EDGE).min(1.) * 9.;
        if up > 0. && y < px(0.) {
            speed(up)
        } else if down > 0. && y > -self.sidebar_scroll.max_offset().height {
            -speed(down)
        } else {
            0.
        }
    }

    /// Let go of `row`: it stays where it shows, or goes in the folded group
    /// that's lit.
    fn drop_row(&mut self, row: Row, cx: &mut Context<Self>) {
        if let Some(to) = self.row_drop.take() {
            self.place(row, to, cx);
        }
        self.let_go();
        self.drag_home = None;
        self.end_row_drag(cx);
        cx.notify();
    }

    /// Have the held row glide to its place from where the pointer has it.
    fn let_go(&mut self) {
        let Some(row) = self.drag_row else {
            return;
        };
        let at = self.drag_at - self.drag_grip;
        let down = at.y - self.sidebar_scroll.bounds().top() - self.sidebar_scroll.offset().y;
        self.anim.row_tops.borrow_mut().dropped =
            Some((row, point(f32::from(at.x), f32::from(down))));
    }

    /// The row in hand, whole, under the pointer and over everything else.
    fn held_row(&self, row: AnyElement) -> AnyElement {
        let at = self.drag_at - self.drag_grip;
        deferred(
            div()
                .absolute()
                // The row has its own margins, 8 on each side.
                .left(at.x - px(8.))
                .top(at.y)
                .w(self.drag_width + px(16.))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .mx(px(8.))
                        .rounded(px(7.))
                        .bg(rgb(pal().pane_bg))
                        .shadow_md(),
                )
                .child(row),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// The drag is over. Unless the row was dropped, it goes back.
    pub(crate) fn end_row_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag_home.is_some() {
            self.let_go();
            self.drag_back(cx);
        }
        self.drag_home = None;
        self.row_drop = None;
        self.drag_row = None;
        self.drag_from = None;
        self.spring += 1;
    }

    // ---- moving rows ----------------------------------------------------

    /// Move a row one place up or down, past a whole group beside it. A
    /// workspace at its group's edge steps out into the one around it.
    pub(crate) fn nudge(&mut self, row: Row, down: bool, cx: &mut Context<Self>) {
        if let Some(to) = workspace::nudged(&self.workspaces, &self.groups, row, down) {
            self.place(row, to, cx);
        }
    }

    pub(crate) fn nudge_workspace(&mut self, index: usize, down: bool, cx: &mut Context<Self>) {
        if let Some(w) = self.workspaces.get(index) {
            self.nudge(Row::Workspace(w.id), down, cx);
        }
    }

    /// To the top of its group, or of the list.
    pub(crate) fn workspace_to_top(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(w) = self.workspaces.get(index) {
            self.place(Row::Workspace(w.id), Place::First(w.group), cx);
        }
    }

    /// To the end of its group, or of the list (above the cleanup group, which
    /// stays last).
    pub(crate) fn workspace_to_bottom(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(w) = self.workspaces.get(index) {
            self.place(Row::Workspace(w.id), Place::Last(w.group), cx);
        }
    }

    /// Add a group, to go at `to`.
    fn add_group(&mut self, name: String, to: Option<Place>) -> usize {
        self.next_group += 1;
        let id = self.next_group;
        self.groups.push(Group::new(id, name, None));
        if let Some(to) = to {
            workspace::place(&mut self.workspaces, &mut self.groups, Row::Group(id), to);
        }
        id
    }

    /// A new group holding workspace `index`, named after its folder, where
    /// the workspace was.
    pub(crate) fn new_group(&mut self, index: usize, cx: &mut Context<Self>) -> Option<usize> {
        let w = self.workspaces.get(index)?;
        let row = Row::Workspace(w.id);
        let name = w
            .cwd(cx)
            .map_or_else(|| w.name(cx), |c| folder_name(&group_key(&c)));
        // Out of the cleanup group, which holds no groups.
        let to = match w.group {
            Some(g) if self.groups.iter().any(|x| x.id == g && x.cleanup) => Place::Last(None),
            _ => Place::Before(row),
        };
        let id = self.add_group(name, Some(to));
        self.place(row, Place::First(Some(id)), cx);
        Some(id)
    }

    /// A new, empty group at `to`.
    pub(crate) fn new_empty_group(
        &mut self,
        name: String,
        to: Place,
        cx: &mut Context<Self>,
    ) -> usize {
        let parent = workspace::place_parent(&self.workspaces, &self.groups, to);
        self.unfold_group(parent);
        let id = self.add_group(name, Some(to));
        self.rearrange(cx, |_, _| ());
        id
    }

    /// A new, empty group at `to`, with its name ready to type. Escape takes
    /// it away again.
    fn start_new_group(&mut self, to: Place, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.new_empty_group("New Group".into(), to, cx);
        self.start_group_rename(id, window, cx);
        self.fresh_group = Some(id);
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

    /// Put workspace `index` last in group `group`, or, with None, out of
    /// any: right below the outermost it was in.
    pub(crate) fn set_group(&mut self, index: usize, group: Option<usize>, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.get(index).filter(|w| w.group != group) else {
            return;
        };
        let to = match (group, workspace::group_path(&self.groups, w.group).first()) {
            (None, Some(&g)) => Place::After(Row::Group(g)),
            _ => Place::Last(group),
        };
        self.place(Row::Workspace(w.id), to, cx);
    }

    /// Move workspace `index` into the "Cleanup" group (made if need be),
    /// which stays last in the sidebar. Returns its new index.
    pub(crate) fn move_to_cleanup(&mut self, index: usize, cx: &mut Context<Self>) -> usize {
        let Some(id) = self.workspaces.get(index).map(|w| w.id) else {
            return index;
        };
        let group = match self.groups.iter_mut().find(|g| g.cleanup) {
            Some(g) => {
                g.collapsed = false;
                g.id
            }
            None => {
                self.next_group += 1;
                self.groups.push(Group {
                    cleanup: true,
                    ..Group::new(self.next_group, workspace::CLEANUP_GROUP.into(), None)
                });
                self.next_group
            }
        };
        // Straight in: an empty cleanup group doesn't outlast a tidying.
        self.workspaces[index].group = Some(group);
        self.workspaces[index].rank = i64::MAX;
        self.rearrange(cx, |_, _| ());
        self.ws_index(id).unwrap_or(index)
    }

    /// Dissolve group `group`: what's in it takes its place.
    pub(crate) fn ungroup(&mut self, group: usize, cx: &mut Context<Self>) {
        self.rearrange(cx, |ws, groups| workspace::dissolve(ws, groups, group));
    }

    /// Fold or unfold every group.
    pub(crate) fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        for g in &mut self.groups {
            g.collapsed = fold;
        }
        cx.notify();
    }

    fn has_fold_buttons(&self) -> bool {
        !self.activity_open && !self.groups.is_empty()
    }

    /// The titlebar's Collapse All and Expand All, while there are groups in
    /// sight. One with nothing left to do is dimmed.
    fn fold_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.has_fold_buttons() {
            return vec![];
        }
        [
            ("collapse-all", "chevrons-down-up", "Collapse All", true),
            ("expand-all", "chevrons-up-down", "Expand All", false),
        ]
        .into_iter()
        .map(|(id, name, label, fold)| {
            let done = self.groups.iter().all(|g| g.collapsed == fold);
            crate::theme::icon_button(id, name)
                .when(done, |d| d.opacity(0.4))
                .tooltip(move |window, cx| {
                    let action: &dyn Action = if fold {
                        &crate::CollapseAllGroups
                    } else {
                        &crate::ExpandAllGroups
                    };
                    gpui_component::tooltip::Tooltip::new(label)
                        .action(action, None)
                        .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.fold_all(fold, cx)))
                .into_any_element()
        })
        .collect()
    }

    /// Delete group `group` and close the workspaces in it, asking first if
    /// there are any.
    fn delete_group(&mut self, group: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self
            .groups
            .iter()
            .find(|g| g.id == group)
            .map(|g| g.name.clone())
        else {
            return;
        };
        let n = self
            .workspaces
            .iter()
            .filter(|w| workspace::in_group(&self.groups, w, group))
            .count();
        if n == 0 {
            self.drop_group(group, cx);
            return;
        }
        let them = if n == 1 {
            "The workspace in it will be closed, with whatever is running there.".to_string()
        } else {
            format!("The {n} workspaces in it will be closed, with whatever is running there.")
        };
        let rx = crate::alert::confirm(
            window,
            cx,
            crate::alert::Confirm {
                message: &format!("Delete “{name}”?"),
                info: &format!("{them} Ungroup keeps them."),
                button: "Delete",
                suppress: "",
                skip_key: "",
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            if rx.await == Ok(true) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.close_group(group, window, cx);
                    this.drop_group(group, cx);
                });
            }
        })
        .detach();
    }

    /// Take away group `group` and the groups in it, if no workspace is left
    /// in them.
    fn drop_group(&mut self, group: usize, cx: &mut Context<Self>) {
        self.rearrange(cx, |ws, groups| {
            if ws.iter().any(|w| workspace::in_group(groups, w, group)) {
                return;
            }
            let gone: Vec<usize> = groups
                .iter()
                .filter(|g| workspace::group_path(groups, Some(g.id)).contains(&group))
                .map(|g| g.id)
                .collect();
            groups.retain(|g| !gone.contains(&g.id));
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
            let id = self.add_group(folder_name(k), None);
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
                let to = Place::Before(Row::Workspace(self.workspaces[wi].id));
                self.add_group(crate::servers::label(&host), Some(to))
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
            let id = self.add_group(crate::servers::label(&h), None);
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

    /// A new workspace last in group `group`, in the folder of the first
    /// workspace in it, or in the nearest group around it with any.
    fn new_workspace_in_group(
        &mut self,
        group: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = workspace::group_path(&self.groups, Some(group))
            .iter()
            .rev()
            .find_map(|g| {
                let mut all = self.workspaces.iter();
                all.find(|w| workspace::in_group(&self.groups, w, *g))
            })
            .and_then(|w| w.cwd(cx))
            .or_else(|| self.focused_cwd(cx));
        self.place_next = Some(Place::Last(Some(group)));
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
                    this.fresh_group = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }
                // Clicking away keeps what's typed. Return and Escape have
                // closed the field by now.
                InputEvent::Blur if this.renaming_group.as_ref().is_some_and(|r| r.0 == group) => {
                    let name = one_line(&input.read(cx).value());
                    if let Some(g) = this.groups.iter_mut().find(|g| g.id == group)
                        && !name.is_empty()
                    {
                        g.name = name;
                    }
                    this.renaming_group = None;
                    this.fresh_group = None;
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
        let can = |down| {
            workspace::nudged(&app.workspaces, &app.groups, Row::Workspace(id), down).is_some()
        };
        let (up, down) = (can(false), can(true));
        let groups = app.groups_listed();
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
                .disabled(!up)
                .on_click(act(|t, i, _, cx| t.nudge_workspace(i, false, cx))),
        )
        .item(
            PopupMenuItem::new("Move Down")
                .disabled(!down)
                .on_click(act(|t, i, _, cx| t.nudge_workspace(i, true, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Top")
                .disabled(!up)
                .on_click(act(|t, i, _, cx| t.workspace_to_top(i, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Bottom")
                .disabled(!down)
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
                    m.item(PopupMenuItem::new("Unlink Merge Request").on_click(act(
                        |t, i, _, cx| {
                            t.workspaces[i].mr_key = Some(String::new());
                            t.sync_jira_watched(cx);
                            cx.notify();
                        },
                    )))
                })
                .item(PopupMenuItem::new("Refresh Jira & MR Status").on_click(act(
                    |t, _, _, cx| {
                        crate::jira::store(cx).update(cx, |s, cx| s.refresh_now(cx));
                        t.sync_mr_workspaces(cx);
                        t.sync_jira_watched(cx);
                        cx.notify();
                    },
                )))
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
        let (color, collapsed, parent, cleanup) = (g.color, g.collapsed, g.parent, g.cleanup);
        // The groups it can go in.
        let targets: Vec<(usize, String)> = {
            let app = app.read(cx);
            app.groups_listed()
                .into_iter()
                .filter(|(id, _)| {
                    let to = Place::Last(Some(*id));
                    workspace::fits(&app.workspaces, &app.groups, Row::Group(gid), to)
                })
                .collect()
        };
        let move_menu = {
            let this = this.clone();
            move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let go = |to: Option<usize>| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            this.place(Row::Group(gid), Place::Last(to), cx);
                        })
                        .ok();
                    }
                };
                menu = menu.item(
                    PopupMenuItem::new("Top Level")
                        .checked(parent.is_none())
                        .on_click(go(None)),
                );
                if !targets.is_empty() {
                    menu = menu.separator();
                }
                for (id, label) in &targets {
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(parent == Some(*id))
                            .on_click(go(Some(*id))),
                    );
                }
                menu
            }
        };
        let (up, down, empty) = {
            let app = app.read(cx);
            let can = |down| {
                workspace::nudged(&app.workspaces, &app.groups, Row::Group(gid), down).is_some()
            };
            let empty = workspace::rows_in(&app.workspaces, &app.groups, Some(gid)).is_empty();
            (can(false), can(true), empty)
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
        .when(!cleanup, |m| {
            m.item(
                PopupMenuItem::new("New Group Inside").on_click(act(|t, g, w, cx| {
                    t.start_new_group(Place::First(Some(g)), w, cx)
                })),
            )
        })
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
        .when(!cleanup, |m| {
            m.submenu("Move to Group", window, cx, move_menu)
        })
        .item(
            PopupMenuItem::new("Move Up")
                .disabled(!up)
                .on_click(act(|t, g, _, cx| t.nudge(Row::Group(g), false, cx))),
        )
        .item(
            PopupMenuItem::new("Move Down")
                .disabled(!down)
                .on_click(act(|t, g, _, cx| t.nudge(Row::Group(g), true, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Top")
                .disabled(!up)
                .on_click(act(|t, g, _, cx| t.group_to_end(g, false, cx))),
        )
        .item(
            PopupMenuItem::new("Move to Bottom")
                .disabled(!down)
                .on_click(act(|t, g, _, cx| t.group_to_end(g, true, cx))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Ungroup")
                .disabled(empty)
                .on_click(act(|t, g, _, cx| t.ungroup(g, cx))),
        )
        .item(
            PopupMenuItem::new(if empty {
                "Delete Group"
            } else {
                "Delete Group…"
            })
            .on_click(act(|t, g, w, cx| t.delete_group(g, w, cx))),
        )
    }

    /// The menu of the sidebar's empty space.
    fn list_menu(this: WeakEntity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let none = this
            .upgrade()
            .is_none_or(|app| app.read(cx).groups.is_empty());
        let act = |f: fn(&mut AbroMux, &mut Window, &mut Context<AbroMux>)| {
            let this = this.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| f(this, window, cx)).ok();
            }
        };
        menu.item(
            PopupMenuItem::new("New Workspace").on_click(act(|t, w, cx| {
                t.place_next = Some(Place::Last(None));
                t.new_workspace_here(w, cx)
            })),
        )
        .item(
            PopupMenuItem::new("New Group")
                .on_click(act(|t, w, cx| t.start_new_group(Place::Last(None), w, cx))),
        )
        .separator()
        .item(
            PopupMenuItem::new("Collapse All")
                .disabled(none)
                .on_click(act(|t, _, cx| t.fold_all(true, cx))),
        )
        .item(
            PopupMenuItem::new("Expand All")
                .disabled(none)
                .on_click(act(|t, _, cx| t.fold_all(false, cx))),
        )
    }

    /// Group `group` to the top or bottom of the group it's in.
    fn group_to_end(&mut self, group: usize, bottom: bool, cx: &mut Context<Self>) {
        let row = Row::Group(group);
        let parent = workspace::parent_of(&self.workspaces, &self.groups, row);
        let to = if bottom { Place::Last } else { Place::First };
        self.place(row, to(parent), cx);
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
            .filter(|w| workspace::in_group(&self.groups, w, group))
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
        let shown = self.shown_rows();
        let sizes: Vec<(Row, usize, f32)> = shown
            .iter()
            .map(|r| (r.row, r.depth, self.row_height(r.row)))
            .collect();
        self.anim.row_tops.borrow_mut().track(
            &sizes,
            !self.anim.folding.is_empty(),
            crate::motion::current(crate::motion::Kind::Glide, cx),
        );
        let drop = self.row_drop.filter(|_| cx.has_active_drag());
        // Whether row `i` is `row` or in it.
        let within = |i: usize, row: Row| {
            shown[i].row == row || matches!(row, Row::Group(g) if shown[i].path.contains(&g))
        };
        let mut rows: Vec<AnyElement> = vec![];
        let mut held = None;
        // The selected workspace's row, to scroll into view when asked.
        let mut active_row = None;
        for (i, r) in shown.iter().enumerate() {
            // The one in hand is drawn under the pointer, so not set in.
            let depth = if self.holds(r.row) { 0 } else { r.depth };
            let (content, fold) = match r.row {
                Row::Group(id) => {
                    let Some(g) = self.groups.iter().find(|g| g.id == id) else {
                        continue;
                    };
                    let header = self.render_group_header(g, depth, cx);
                    (div().child(header), self.fold_of(&r.path))
                }
                Row::Workspace(id) => {
                    let Some(wi) = self.ws_index(id) else {
                        continue;
                    };
                    let row = self.render_workspace_row(wi, &self.workspaces[wi], depth, cx);
                    if wi == self.active {
                        active_row = Some(rows.len());
                        let links = self.render_links(wi, depth, cx);
                        let d = div().child(row);
                        (
                            d.children(links.map(|l| div().mt(px(ROW_GAP)).child(l))),
                            None,
                        )
                    } else {
                        (div().child(row), self.fold_of(&r.path))
                    }
                }
            };
            // Where it would land is a gap as tall as it is.
            let content = if self.holds(r.row) {
                held = Some(self.held_row(content.into_any_element()));
                div().h(px(self.row_height(r.row)))
            } else {
                content
            };
            // A folded group about to take it in is lit.
            let lit = match drop {
                Some(Place::First(Some(g))) if within(i, Row::Group(g)) => {
                    let depth = shown.iter().find(|r| r.row == Row::Group(g));
                    depth.map(|r| r.depth)
                }
                _ => None,
            };
            rows.push(self.tree_row(r, fold, lit, content.into_any_element()));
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
            // A drag is followed here for the whole list, so it lands
            // somewhere sensible between rows and beyond them too.
            .when(!self.activity_open, |d| {
                d.on_drag_move(cx.listener(|this, ev: &DragMoveEvent<DraggedRow>, _, cx| {
                    let held = ev.drag(cx).clone();
                    this.drag_row_to(&held, ev.event.position, cx);
                }))
                .on_drop(cx.listener(|this, d: &DraggedRow, _, cx| this.drop_row(d.row, cx)))
            })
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
                    // Hide while sliding out (the pane titlebar already shows
                    // them, and these would pass under the traffic lights);
                    // fade in on macOS as they clear the traffic lights.
                    .when(self.sidebar, |d| {
                        let buttons = div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(self.fold_buttons(cx))
                            .children(self.titlebar_buttons(cx));
                        let w = self.sidebar_width;
                        // How wide the sidebar is once they're clear of them.
                        let clear = if self.has_fold_buttons() { 206. } else { 150. };
                        let fade = (w - clear).clamp(1., 30.);
                        match self.anim.sidebar {
                            Some((true, n, m)) if abromux_platform::MACOS => {
                                d.child(buttons.with_animation(
                                    ("sidebar-buttons-in", n),
                                    m.animation(),
                                    move |d, t| d.opacity(((w * t - clear) / fade).clamp(0., 1.)),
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
                        // The space below the last row, with its own menu: a
                        // tab dropped here becomes a new workspace.
                        .child(
                            div()
                                .id("sidebar-end-menu")
                                .flex_1()
                                .flex()
                                .flex_col()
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
                                        .on_drop(cx.listener(
                                            |this, d: &crate::DraggedTab, window, cx| {
                                                this.tab_over_new_ws = false;
                                                this.tab_drop = None;
                                                if let Err(e) = this.tab_to_new_workspace(
                                                    d.sid, None, true, window, cx,
                                                ) {
                                                    window.push_notification(
                                                        Notification::warning(e.to_string()),
                                                        cx,
                                                    );
                                                }
                                                cx.notify();
                                            },
                                        ))
                                        .context_menu({
                                            let this = cx.entity().downgrade();
                                            move |menu, window, cx| {
                                                crate::browser::track_menu(window, cx);
                                                Self::list_menu(this.clone(), menu, cx)
                                            }
                                        }),
                                ),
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
            .children(held)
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

    fn is_folded(&self, group: usize) -> bool {
        // One being dragged goes as its header alone.
        self.holds(Row::Group(group)) || self.groups.iter().any(|g| g.id == group && g.collapsed)
    }

    /// Whether a row in the groups of `path` is out of sight: one of them is
    /// folded, and done folding.
    fn folded_away(&self, path: &[usize]) -> bool {
        path.iter()
            .any(|g| self.is_folded(*g) && !self.anim.folding.contains_key(g))
    }

    /// The fold a row in the groups of `path` moves with: the outermost
    /// running.
    fn fold_of(&self, path: &[usize]) -> Option<(bool, usize, Motion)> {
        path.iter().find_map(|g| self.anim.folding.get(g).copied())
    }

    /// A sidebar row, with a line down from the header of each group it's in.
    /// It's tinted `lit` groups in if a drop there goes in it. While a group
    /// around it folds, it shrinks away, and grows back as it unfolds.
    fn tree_row(
        &self,
        shown: &Shown,
        fold: Option<(bool, usize, Motion)>,
        lit: Option<usize>,
        row: AnyElement,
    ) -> AnyElement {
        let key = shown.row;
        let tops = self.anim.row_tops.borrow();
        let across = tops
            .glide
            .as_ref()
            .and_then(|g| g.dropped)
            .filter(|(row, _)| *row == key)
            .map(|(_, x)| x);
        let glide = tops
            .glide
            .as_ref()
            .and_then(|g| Some((g.n, g.motion, *g.from.get(&key)?)))
            .filter(|(_, _, from)| across.is_some() || from.is_none_or(|d| d.abs() > 0.5));
        // The row glides; the tree's lines are where they belong at once.
        let row = match glide {
            Some((n, m, from)) => {
                let row = div().relative().child(row).with_animation(
                    ElementId::Name(format!("glide-{n}-{key:?}").into()),
                    m.animation(),
                    move |d, t| match from {
                        Some(from) => d
                            .top(px(from * (1. - t)))
                            .left(px(across.unwrap_or(0.) * (1. - t))),
                        None => d.opacity(t),
                    },
                );
                // The one just let go lands on top of the others.
                if across.is_some() {
                    deferred(row).into_any_element()
                } else {
                    row.into_any_element()
                }
            }
            None => row,
        };
        drop(tops);
        let heights = self.anim.row_heights.clone();
        let measured = {
            let heights = heights.clone();
            div()
                .flex_none()
                .relative()
                .child(
                    canvas(
                        move |b, _, _| {
                            heights.borrow_mut().insert(key, b.size.height);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .when_some(lit, |d, depth| {
                    d.child(
                        div()
                            .absolute()
                            .left(indent(depth))
                            .right(px(8.))
                            .top_0()
                            .bottom(px(-ROW_GAP))
                            .bg(rgba(pal().drop_tint)),
                    )
                })
                .children((0..shown.depth.min(MAX_INDENTS)).map(|d| {
                    div()
                        .absolute()
                        .left(indent(d) + px(10.))
                        .top_0()
                        // Over the gap to the next row.
                        .bottom(px(-ROW_GAP))
                        .w(px(1.))
                        .bg(rgb(pal().border))
                }))
                .child(row)
        };
        if let Some((folding, n, m)) = fold {
            let shown = move |t: f32| if folding { 1. - t } else { t };
            return div()
                .flex_none()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(measured)
                .with_animation(
                    ElementId::Name(format!("fold-{n}-{key:?}").into()),
                    m.animation(),
                    move |d, t| {
                        let p = shown(t);
                        // First frame of a group that started collapsed: hide
                        // at 0px while `measured` records its height for the
                        // next frame.
                        match heights.borrow().get(&key).copied() {
                            Some(h) => d.h(h * p).mt(px(-ROW_GAP * (1. - p))).opacity(p),
                            None if !folding => d.h(px(0.)).mt(px(-ROW_GAP)).opacity(0.),
                            None => d.opacity(p),
                        }
                    },
                )
                .into_any_element();
        }
        measured.into_any_element()
    }

    fn render_group_header(&self, g: &Group, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let gid = g.id;
        let z = cx.global::<Settings>().sidebar.font_size / 12.5;
        let inside = || {
            self.workspaces
                .iter()
                .filter(|w| workspace::in_group(&self.groups, w, gid))
        };
        let count = inside().count();
        let unread = inside().any(|w| self.ws_unread(w));
        // The chevron turns as the group folds.
        let turned = |open: f32| Transformation::rotate(percentage(0.25 * open));
        let chevron = icon("chevron-right")
            .size(px(10. * z))
            .text_color(rgb(pal().muted));
        let chevron = match self.anim.folding.get(&gid).copied() {
            Some((folding, n, m)) => chevron
                .with_animation(("group-chevron", n), m.animation(), move |i, t| {
                    i.with_transformation(turned(if folding { 1. - t } else { t }))
                })
                .into_any_element(),
            None => chevron
                .with_transformation(turned(if self.is_folded(gid) { 0. } else { 1. }))
                .into_any_element(),
        };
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
            .mr(px(8.))
            .ml(indent(depth))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .text_size(px(12. * z))
            .line_height(px(18. * z))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(pal().text))
            .on_hover(
                cx.listener(move |this, on: &bool, _, cx| this.set_hover(Row::Group(gid), *on, cx)),
            )
            .child(
                self.hover_fades
                    .apply(Row::Group(gid), "group-hover-bg", hover_tint(6.)),
            )
            // On release, not press, so dragging the header doesn't fold
            // or unfold it (a drag cancels the click).
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_group(gid, cx);
            }))
            .on_drag(
                DraggedRow {
                    row: Row::Group(gid),
                    grip: Rc::default(),
                },
                |d, grip, _, cx| {
                    d.grip.set(grip);
                    cx.new(|_| d.clone())
                },
            )
            .child(chevron)
            .child(
                icon(if self.is_folded(gid) {
                    "folder"
                } else {
                    "folder-open"
                })
                .size(px(13. * z))
                .text_color(g.color.map_or(rgb(pal().muted), rgb)),
            )
            .child(match renaming {
                Some(input) => div()
                    .flex_1()
                    .min_w_0()
                    .h(px(18. * z))
                    .ml(px(-5.))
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
                            if let Some(g) = this.fresh_group.take() {
                                this.drop_group(g, cx);
                            }
                            this.focus_active(window, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .text_size(px(12. * z))
                            .h_full()
                            .px_0()
                            .py_0(),
                    )
                    .into_any_element(),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(g.name.clone())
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
            // The count, whose place the buttons take under the mouse.
            .child(
                div()
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(38. * z))
                    .h(px(18. * z))
                    .when(count > 0, |d| {
                        d.child(
                            self.hover_fades.apply_inverse(
                                Row::Group(gid),
                                "group-count-fade",
                                div()
                                    .pr(px(3.))
                                    .text_size(px(11. * z))
                                    .text_color(rgb(pal().muted))
                                    .font_weight(FontWeight::NORMAL)
                                    .child(count.to_string()),
                            ),
                        )
                    })
                    .child(
                        self.hover_fades.apply(
                            Row::Group(gid),
                            "group-new-fade",
                            div()
                                .absolute()
                                .right_0()
                                .flex()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .when(!g.cleanup, |d| {
                                    d.child(
                                        header_button("group-new-group", gid, "folder-plus", z)
                                            .tooltip(tip("New Group Inside"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.start_new_group(
                                                    Place::First(Some(gid)),
                                                    window,
                                                    cx,
                                                )
                                            })),
                                    )
                                })
                                .child(
                                    header_button("group-new", gid, "plus", z)
                                        .tooltip(tip("New Workspace in Group"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.new_workspace_in_group(gid, window, cx)
                                        })),
                                ),
                        ),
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
            .apply(Row::Workspace(id), "ws-close-fade", button)
    }

    fn render_workspace_row(
        &self,
        i: usize,
        ws: &Workspace,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        div()
            .id(("ws", ws.id))
            .group(group.clone())
            .relative()
            .when(away, |s| s.opacity(0.5))
            .mr(px(8.))
            // A group's workspaces sit in from its header.
            .ml(indent(depth))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .cursor_pointer()
            .when_some(bg, |s, bg| s.bg(bg))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                this.set_hover(Row::Workspace(id), *on, cx)
            }))
            // A filled row keeps its fill under the mouse.
            .when(!filled, |s| {
                s.child(
                    self.hover_fades
                        .apply(Row::Workspace(id), "ws-hover-bg", hover_tint(7.)),
                )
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
                DraggedRow {
                    row: Row::Workspace(id),
                    grip: Rc::default(),
                },
                |d, grip, _, cx| {
                    d.grip.set(grip);
                    cx.new(|_| d.clone())
                },
            )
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
                                            Row::Workspace(id),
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
                let issue = crate::jira::store(cx)
                    .read(cx)
                    .issues
                    .get(&jira_key)
                    .cloned();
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
                    let pipe = (l.state == "opened")
                        .then_some(l.pipeline)
                        .flatten()
                        .and_then(|p| {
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
                                "pending"
                                | "created"
                                | "preparing"
                                | "waiting_for_resource"
                                | "scheduled" => (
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
    pub(crate) fn render_links(
        &self,
        wi: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let items = self.workspaces[wi].pinned_surfaces();
        if items.is_empty() || !cx.global::<Settings>().sidebar.show_links {
            return None;
        }
        let z = cx.global::<Settings>().sidebar.font_size / 12.5;
        let visible = self.visible_tabs(wi);
        let hints = self.hints == Some(Hints::Links);
        let ws = &self.workspaces[wi];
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
                .mr(px(8.))
                .ml(indent(depth) + px(if depth > 0 { 8. } else { 0. }))
                .pl(px(10.))
                .pb(px(4.))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element(),
        )
    }
}

/// A small button in a group's header.
fn header_button(id: &'static str, group: usize, name: &str, z: f32) -> Stateful<Div> {
    div()
        .id((id, group))
        .flex_none()
        .rounded(px(4.))
        .p(px(3.))
        .hover(|s| s.bg(tint(0x22)))
        .child(icon(name).size(px(12. * z)).text_color(rgb(pal().muted)))
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| gpui_component::tooltip::Tooltip::new(text).build(window, cx)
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
    use super::{HoverFades, Row, short_path};

    #[test]
    fn hover_fade_turns_back_from_where_it_was() {
        let row = Row::Workspace(1);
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
