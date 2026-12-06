//! The Activity view (⌘., the eye in the titlebar): the sidebar lists every
//! agent and program that reports its state, across workspaces, grouped as
//! Blocked, Working and Done, instead of the workspaces. Clicking one goes
//! to its terminal.
//!
//! It follows what the sidebar pills follow: agent hooks and Claude tabs
//! (`set_agent_status`) and programs' own OSC 7501 / 9;4 reports
//! (`program_status_changed`).

use crate::{AbroMux, theme::*};
use abromux_core::program_status::State as ProgramState;
use gpui::{prelude::*, *};
use std::collections::HashMap;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Blocked,
    Working,
    Done,
}

impl State {
    const ALL: [State; 3] = [State::Blocked, State::Working, State::Done];

    fn heading(self) -> &'static str {
        match self {
            State::Blocked => "Blocked",
            State::Working => "Working",
            State::Done => "Done",
        }
    }

    /// From an agent pill's colour (`set_agent_status`'s callers pass one of
    /// the status colours).
    pub fn of_color(color: u32) -> State {
        match color {
            crate::status::WARNING => State::Blocked,
            crate::status::RUNNING => State::Working,
            _ => State::Done,
        }
    }

    pub fn of_program(state: ProgramState) -> State {
        match state {
            ProgramState::Blocked => State::Blocked,
            ProgramState::Working => State::Working,
            _ => State::Done,
        }
    }
}

pub struct Entry {
    /// "Claude", "Codex", or the program's name.
    pub who: String,
    pub state: State,
    /// When it last changed state.
    pub since: SystemTime,
    /// What it's doing while working: the tool it last ran, or a
    /// program's own message.
    pub doing: Option<String>,
    /// What it asked while blocked (permission prompt, question, OSC 7501 msg).
    pub asked: Option<String>,
    /// Reported by the program itself, not an agent's hooks.
    pub program: bool,
    /// Failed rather than finished (a program's error state).
    pub failed: bool,
}

fn update_entry<K: Eq + std::hash::Hash>(
    activity: &mut HashMap<K, Entry>,
    surface: K,
    who: &str,
    state: Option<State>,
    failed: bool,
    program: bool,
) {
    let Some(state) = state else {
        if activity.get(&surface).is_some_and(|e| e.program == program) {
            activity.remove(&surface);
        }
        return;
    };
    let e = activity.entry(surface).or_insert_with(|| Entry {
        who: who.into(),
        state,
        since: SystemTime::now(),
        doing: None,
        asked: None,
        program,
        failed,
    });
    if e.state != state || e.failed != failed {
        e.state = state;
        e.since = SystemTime::now();
        e.failed = failed;
        if state != State::Working {
            e.doing = None;
        }
        if state != State::Blocked {
            e.asked = None;
        }
    }
    e.who = who.into();
    e.program = program;
}

impl AbroMux {
    /// Terminal `surface` is now in `state` (None: nothing to show any more).
    pub(crate) fn set_activity(
        &mut self,
        surface: EntityId,
        who: &str,
        state: Option<State>,
        failed: bool,
        program: bool,
    ) {
        update_entry(&mut self.activity, surface, who, state, failed, program);
    }

    pub(crate) fn set_activity_doing(&mut self, surface: EntityId, doing: Option<String>) {
        if let Some(e) = self.activity.get_mut(&surface)
            && e.state == State::Working
        {
            e.doing = doing.map(|d| crate::one_line(&d)).filter(|d| !d.is_empty());
        }
    }

    pub(crate) fn set_activity_asked(&mut self, surface: EntityId, asked: Option<String>) {
        if let Some(e) = self.activity.get_mut(&surface)
            && e.state == State::Blocked
        {
            e.asked = asked.map(|a| crate::one_line(&a)).filter(|a| !a.is_empty());
        }
    }

    pub(crate) fn toggle_activity(&mut self, cx: &mut Context<Self>) {
        if self.activity_open && self.sidebar {
            self.activity_open = false;
        } else {
            self.activity_open = true;
            self.sidebar = true;
        }
        cx.notify();
    }

    /// Something is working, so its dots need redrawing.
    pub(crate) fn activity_spinning(&self) -> bool {
        self.activity
            .iter()
            .any(|(s, e)| e.state == State::Working && self.workspaces.iter().any(|w| w.owns(*s)))
    }

    /// An agent or program in workspace `ws` is working: its row gets dots.
    pub(crate) fn ws_working(&self, ws: &crate::workspace::Workspace) -> bool {
        self.activity
            .iter()
            .any(|(s, e)| e.state == State::Working && ws.owns(*s))
    }

    /// Something is waiting for you: the eye gets a dot.
    pub(crate) fn activity_blocked(&self) -> bool {
        self.activity
            .iter()
            .any(|(s, e)| e.state == State::Blocked && self.workspaces.iter().any(|w| w.owns(*s)))
    }

    /// The Activity view's rows in the order it shows them: each one's
    /// terminal, and whether it opens floating (a blocked agent, to answer
    /// and go back). Blocked, then unread notifications, Working, Done.
    fn activity_order(&self) -> Vec<(EntityId, bool)> {
        let in_ws = |s: EntityId| self.workspaces.iter().any(|w| w.owns(s));
        let mut out = vec![];
        for state in State::ALL {
            let mut entries: Vec<(EntityId, &Entry)> = self
                .activity
                .iter()
                .filter(|(s, e)| e.state == state && in_ws(**s))
                .map(|(s, e)| (*s, e))
                .collect();
            entries.sort_by_key(|e| std::cmp::Reverse(e.1.since));
            out.extend(
                entries
                    .into_iter()
                    .map(|(s, _)| (s, state == State::Blocked)),
            );
            if state == State::Blocked {
                let mut seen = std::collections::HashSet::new();
                out.extend(
                    self.notifications
                        .iter()
                        .rev()
                        .filter(|n| !n.read && !self.activity.contains_key(&n.surface))
                        .filter(|n| seen.insert(n.surface) && in_ws(n.surface))
                        .map(|n| (n.surface, false)),
                );
            }
        }
        out
    }

    /// ⌘1–⌘8 (⌘9 the last) while the Activity view is open: go to its row
    /// with that digit, as clicking it would.
    pub(crate) fn open_activity_row(
        &mut self,
        digit: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.activity_order();
        let row = if digit == 9 {
            rows.last()
        } else {
            rows.get(digit - 1)
        };
        match row.copied() {
            Some((surface, true)) => {
                self.open_float(surface, window, cx);
            }
            Some((surface, false)) => {
                self.open_surface(surface, window, cx);
            }
            None => {}
        }
    }

    /// Whether ⌘1–⌘9 pick Activity rows rather than workspaces.
    pub(crate) fn activity_shown(&self) -> bool {
        self.activity_open && self.sidebar
    }

    /// The list that replaces the workspaces in the sidebar, in their look:
    /// a row per terminal, the one on screen filled like the selected
    /// workspace.
    pub(crate) fn render_activity(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = SystemTime::now();
        let look = Look::new(cx);
        // Holding ⌘ shows each row's digit shortcut where its age goes.
        let digits: HashMap<EntityId, usize> = if self.hints == Some(crate::Hints::Command) {
            let order = self.activity_order();
            let count = order.len();
            order
                .into_iter()
                .enumerate()
                .filter_map(|(i, (s, _))| crate::shortcut_digit(i, count).map(|d| (s, d)))
                .collect()
        } else {
            HashMap::new()
        };
        let unread_rows = self.render_unread_rows(now, &look, &digits, cx);
        let any_unread =
            self.notifications.iter().any(|n| !n.read) || !self.manual_unread.is_empty();
        let groups: Vec<(State, Vec<(EntityId, &Entry)>)> = State::ALL
            .into_iter()
            .map(|state| {
                let mut entries: Vec<(EntityId, &Entry)> = self
                    .activity
                    .iter()
                    .filter(|(s, e)| {
                        e.state == state && self.workspaces.iter().any(|w| w.owns(**s))
                    })
                    .map(|(s, e)| (*s, e))
                    .collect();
                entries.sort_by_key(|e| std::cmp::Reverse(e.1.since));
                (state, entries)
            })
            .collect();
        // Put "Mark all read" on the Unread section when it's shown; else on
        // the first section with an unread row (or the first non-empty one) so
        // unread agent notifications can always be cleared from here.
        let mark_on = if !unread_rows.is_empty() || !any_unread {
            None
        } else {
            groups
                .iter()
                .find(|(_, es)| es.iter().any(|(s, _)| self.surface_unread(*s)))
                .or_else(|| groups.iter().find(|(_, es)| !es.is_empty()))
                .map(|(state, _)| *state)
        };
        let mark_read_button = |cx: &mut Context<Self>| {
            div()
                .id("activity-mark-read")
                .px(px(4.))
                .rounded(px(4.))
                .font_weight(FontWeight::NORMAL)
                .cursor_pointer()
                .hover(|s| s.bg(rgba(pal().hover)).text_color(rgb(pal().text)))
                .on_click(cx.listener(|this, _, _, cx| {
                    for n in this.notifications.iter_mut() {
                        n.read = true;
                    }
                    this.manual_unread.clear();
                    this.refresh_unread(cx);
                    cx.notify();
                }))
                .child("Mark all read")
                .into_any_element()
        };
        let mut sections: Vec<AnyElement> = vec![];
        let mut unread_rows = Some(unread_rows);
        for (state, entries) in groups {
            let rows: Vec<AnyElement> = entries
                .into_iter()
                .map(|(s, e)| {
                    self.render_activity_row(s, e, now, &look, digits.get(&s).copied(), cx)
                })
                .collect();
            let action = (mark_on == Some(state)).then(|| mark_read_button(cx));
            sections.extend(section(
                state.heading(),
                state == State::Blocked,
                action,
                rows,
                look.z,
            ));
            // Right after what's blocked: what other terminals told you.
            if state == State::Blocked
                && let Some(rows) = unread_rows.take()
                && !rows.is_empty()
            {
                sections.extend(section(
                    "Unread",
                    false,
                    Some(mark_read_button(cx)),
                    rows,
                    look.z,
                ));
            }
        }
        let empty = sections.is_empty();
        div()
            .id("activity")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb_2()
            .when(empty, |d| {
                d.child(
                    div()
                        .px(px(18.))
                        .py(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(px(12.5 * look.z))
                        .text_color(rgb(pal().muted))
                        .child("No activity")
                        .child(
                            div()
                                .text_size(px(11. * look.z))
                                .child("Agents, programs and notifications show up here."),
                        ),
                )
            })
            .children(sections)
            .into_any_element()
    }

    /// Whether `surface` is what's on screen: the selected workspace's
    /// focused tab.
    fn on_screen(&self, surface: EntityId) -> bool {
        self.ws()
            .focused_surface()
            .is_some_and(|s| s.entity_id() == surface)
    }

    fn render_activity_row(
        &self,
        surface: EntityId,
        e: &Entry,
        now: SystemTime,
        look: &Look,
        digit: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let z = look.z;
        let blocked = e.state == State::Blocked;
        let ws = self.workspaces.iter().find(|w| w.owns(surface));
        let place = ws.map(|w| w.name(cx)).unwrap_or_default();
        let title = self
            .find_tab(surface)
            .map(|s| s.title(cx))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| e.who.clone());
        let age = ago(now, e.since);
        let selected = self.on_screen(surface);
        let unread = self.surface_unread(surface);
        let c = look.colors(selected);
        let lead = match e.who.as_str() {
            "Claude" => badge("claude", 0xd97757, z),
            "Codex" => badge("codex", 0x3a3a3a, z),
            _ => badge("bot", 0x55534e, z),
        }
        .into_any_element();
        let detail = match e.state {
            State::Blocked => Some(
                div()
                    .mt(px(4.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(if selected {
                        rgba(0x0000002e)
                    } else {
                        rgba(crate::status::WARNING << 8 | 0x22)
                    })
                    .text_size(px(10.5 * z))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_color(if selected {
                                c.fg
                            } else {
                                rgb(crate::status::WARNING)
                            })
                            .child("Needs input"),
                    )
                    .children(
                        e.asked
                            .as_ref()
                            .map(|asked| div().text_color(c.fg).line_clamp(2).child(asked.clone())),
                    )
                    .into_any_element(),
            ),
            State::Working => e.doing.clone().map(|doing| {
                div()
                    .mt(px(4.))
                    .flex()
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(if selected {
                                rgba(0x0000002e)
                            } else {
                                tint(0x0d)
                            })
                            .text_size(px(10.5 * z))
                            .child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(rgb(crate::status::RUNNING)),
                            )
                            .child(div().min_w_0().truncate().text_color(c.fg).child(doing)),
                    )
                    .into_any_element()
            }),
            State::Done => self
                .notifications
                .iter()
                .rev()
                .find(|n| !n.read && n.surface == surface && !n.body.is_empty())
                .map(|n| {
                    div()
                        .mt(px(2.))
                        .text_size(px(11. * z))
                        .text_color(c.sub)
                        .line_clamp(2)
                        .child(crate::one_line(&n.body))
                        .into_any_element()
                }),
        };
        let failed = e.failed.then(|| {
            div()
                .flex_none()
                .text_color(if selected {
                    c.fg
                } else {
                    rgb(crate::status::ERROR)
                })
                .child("Failed")
                .into_any_element()
        });
        look.row(
            ("activity", surface.as_u64()).into(),
            selected,
            ws.and_then(|w| w.color),
            lead,
            title,
            place,
            age,
            failed,
            detail,
            unread,
            e.state == State::Working,
            digit,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if blocked {
                this.open_float(surface, window, cx);
            } else {
                this.open_surface(surface, window, cx);
            }
        }))
        .into_any_element()
    }

    /// Unread notifications from terminals with no agent or program state
    /// here (a build's OSC 9, `abromux notify`, the bell): the newest per
    /// terminal. An agent's go on its own row.
    fn render_unread_rows(
        &self,
        now: SystemTime,
        look: &Look,
        digits: &HashMap<EntityId, usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let z = look.z;
        let mut seen = std::collections::HashSet::new();
        self.notifications
            .iter()
            .rev()
            .filter(|n| !n.read && !self.activity.contains_key(&n.surface))
            .filter(|n| seen.insert(n.surface))
            .filter_map(|n| {
                let ws = self.workspaces.iter().find(|w| w.owns(n.surface))?;
                let id = n.id;
                let title = if n.title.is_empty() {
                    self.find_tab(n.surface)
                        .map(|s| s.title(cx))
                        .unwrap_or_default()
                } else {
                    n.title.clone()
                };
                let selected = self.on_screen(n.surface);
                let c = look.colors(selected);
                let body = (!n.body.is_empty()).then(|| {
                    div()
                        .mt(px(2.))
                        .text_size(px(11. * z))
                        .text_color(c.sub)
                        .line_clamp(2)
                        .child(crate::one_line(&n.body))
                        .into_any_element()
                });
                let surface = n.surface;
                Some(
                    look.row(
                        ("activity-note", id).into(),
                        selected,
                        ws.color,
                        badge("bell", 0x55534e, z).into_any_element(),
                        title,
                        ws.name(cx),
                        ago(now, n.at),
                        None,
                        body,
                        false,
                        false,
                        digits.get(&surface).copied(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_surface(surface, window, cx);
                    }))
                    .into_any_element(),
                )
            })
            .collect()
    }
}

impl AbroMux {
    /// The "Needs attention" tray at the bottom of the sidebar
    /// (attention.rs); None when there's nothing on it.
    /// What the "Needs attention" tray lists, most urgent first.
    fn attention_items(&self) -> Vec<crate::attention::Item<EntityId>> {
        let in_ws = |s: EntityId| self.workspaces.iter().any(|w| w.owns(s));
        crate::attention::items(
            self.activity.iter().map(|(s, e)| (*s, e)),
            self.notifications
                .iter()
                .rev()
                .filter(|n| !n.read)
                .map(|n| (n.surface, n.text(), n.at)),
            self.manual_unread.iter().copied(),
            |s| in_ws(s) && !self.on_screen(s),
        )
    }

    /// Go to a tray row's terminal: a blocked agent opens floating, to
    /// answer and go back; anything else is opened in place.
    fn open_attention(
        &mut self,
        surface: EntityId,
        why: crate::attention::Why,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if why == crate::attention::Why::Blocked {
            self.open_float(surface, window, cx);
        } else {
            self.open_surface(surface, window, cx);
        }
    }

    /// `openAttention` (⌘0): open the tray's top row. With the tray empty
    /// or turned off, the key goes on to the next binding that has it
    /// (Reset Font Size in a terminal, Actual Size in a browser).
    pub(crate) fn open_top_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = cx
            .global::<crate::settings::Settings>()
            .sidebar
            .show_attention_tray;
        match self.attention_items().into_iter().next().filter(|_| on) {
            Some(top) => self.open_attention(top.surface, top.why, window, cx),
            None => cx.propagate(),
        }
    }

    pub(crate) fn render_attention_tray(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::attention::{FOLDED_ROWS, Why};
        let list = self.attention_items();
        if list.is_empty() {
            return None;
        }
        let z = Look::new(cx).z;
        let now = SystemTime::now();
        let total = list.len();
        let shown = if self.attention_expanded {
            total
        } else {
            total.min(FOLDED_ROWS)
        };
        let blocked = list.iter().any(|i| i.why == Why::Blocked);
        // Holding the digit shortcuts' modifier shows the top row's key.
        let hint = (self.hints == Some(crate::Hints::Command)
            && crate::keymap::default_modifiers("openAttention")
                == crate::keymap::default_modifiers("workspace1"))
        .then(|| crate::keymap::default_label("openAttention"))
        .filter(|k| !k.is_empty());
        let rows = list.into_iter().take(shown).enumerate().map(|(i, item)| {
            let hint = hint.clone().filter(|_| i == 0);
            let surface = item.surface;
            let why = item.why;
            let ws = self.workspaces.iter().find(|w| w.owns(surface));
            let place = ws.map(|w| w.name(cx)).unwrap_or_default();
            let who = self.activity.get(&surface).map(|e| e.who.as_str());
            let lead = match (item.why, who) {
                (_, Some("Claude")) => badge("claude", 0xd97757, z),
                (_, Some("Codex")) => badge("codex", 0x3a3a3a, z),
                (Why::Unread, _) => badge("bell", 0x55534e, z),
                _ => badge("bot", 0x55534e, z),
            };
            let reason_color = match item.why {
                Why::Blocked => rgb(crate::status::WARNING),
                Why::Failed => rgb(crate::status::ERROR),
                Why::Unread => rgb(pal().muted),
            };
            let text = item
                .text
                .clone()
                .unwrap_or_else(|| item.why.default_text().into());
            let age = (item.since != SystemTime::UNIX_EPOCH && hint.is_none())
                .then(|| ago(now, item.since));
            div()
                .id(("attention", surface.as_u64()))
                .relative()
                .mx(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(pal().hover)))
                .when_some(ws.and_then(|w| w.color), |d, c| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(1.))
                            .top(px(5.))
                            .bottom(px(5.))
                            .w(px(3.))
                            .rounded_full()
                            .bg(rgb(c)),
                    )
                })
                .flex()
                .items_center()
                .gap(px(7.))
                .child(lead)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12. * z))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(pal().text))
                                .child(div().flex_1().min_w_0().truncate().child(place))
                                .children(age.map(|a| {
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_size(px(10.5 * z))
                                        .text_color(rgb(pal().muted))
                                        .child(a)
                                }))
                                .children(hint.map(crate::hint_pill)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11. * z))
                                .text_color(reason_color)
                                .child(text),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_attention(surface, why, window, cx);
                }))
                .into_any_element()
        });
        let rows: Vec<AnyElement> = rows.collect();
        // At the bottom edge, which stays put as the tray grows upward, so
        // a second click in the same place folds it again.
        let more = (total > FOLDED_ROWS).then(|| {
            div()
                .id("attention-more")
                .mx(px(8.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .text_size(px(11. * z))
                .text_color(rgb(pal().muted))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(pal().hover)).text_color(rgb(pal().text)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.attention_expanded = !this.attention_expanded;
                    cx.notify();
                }))
                .child(if self.attention_expanded {
                    "Show fewer".to_string()
                } else {
                    format!("Show {} more", total - FOLDED_ROWS)
                })
        });
        let accent = if blocked {
            crate::status::WARNING
        } else {
            pal().accent_bright
        };
        Some(
            div()
                .id("attention-tray")
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(1.))
                .pt(px(4.))
                .pb(px(6.))
                .border_t_1()
                .border_color(rgb(pal().border))
                // A thin bar in the tray's colour along its top edge, so it
                // reads as more than the sidebar's footer.
                .relative()
                .child(
                    div()
                        .absolute()
                        .top(px(-1.))
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(rgba(accent << 8 | 0xb0)),
                )
                .child(
                    div()
                        .mx(px(8.))
                        .px(px(6.))
                        .py(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(11. * z))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(pal().muted))
                        .child(div().size(px(6.)).rounded_full().bg(rgb(accent)))
                        .child("NEEDS ATTENTION")
                        .child(div().text_color(rgb(pal().text)).child(total.to_string())),
                )
                .child(
                    div()
                        .id("attention-rows")
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        // Expanded, it scrolls rather than taking the sidebar.
                        .max_h(px(260. * z))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .children(more)
                .into_any_element(),
        )
    }
}

/// The sidebar settings the workspace rows draw with.
struct Look {
    /// Font scale, `sidebar.fontSize` over the default.
    z: f32,
    /// The selected row's fill.
    selection: Rgba,
}

struct Colors {
    fg: Rgba,
    sub: Rgba,
}

impl Look {
    fn new(cx: &App) -> Look {
        let s = cx.global::<crate::settings::Settings>();
        Look {
            z: s.sidebar.font_size / 12.5,
            selection: s
                .sidebar
                .selection_color
                .or(s.workspace_colors.selection_color)
                .unwrap_or(rgb(pal().accent)),
        }
    }

    /// The row's background, opaque, for the title's fade to end in.
    fn row_bg(&self, selected: bool, hovered: bool) -> Rgba {
        if selected {
            return self.selection;
        }
        let base = rgba(pal().sidebar_bg);
        if !hovered {
            return base;
        }
        let h = rgba(pal().hover);
        let mix = |b: f32, o: f32| b * (1. - h.a) + o * h.a;
        Rgba {
            r: mix(base.r, h.r),
            g: mix(base.g, h.g),
            b: mix(base.b, h.b),
            a: 1.,
        }
    }

    fn colors(&self, selected: bool) -> Colors {
        if selected {
            Colors {
                fg: rgb(0xffffff),
                sub: rgba(0xffffffc0),
            }
        } else {
            Colors {
                fg: rgb(pal().text),
                sub: rgb(pal().muted),
            }
        }
    }

    /// A row as a workspace's: its colour as a rail on the left, the
    /// selected one filled, then `lead` and the title, with
    /// the workspace and age under them and `detail` below. A `busy` one
    /// has dots running after its title. A `digit` shows its ⌘-digit
    /// shortcut in place of the age.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        id: ElementId,
        selected: bool,
        rail: Option<u32>,
        lead: AnyElement,
        title: String,
        place: String,
        age: String,
        flag: Option<AnyElement>,
        detail: Option<AnyElement>,
        unread: bool,
        busy: bool,
        digit: Option<usize>,
    ) -> Stateful<Div> {
        let z = self.z;
        let c = self.colors(selected);
        let group: SharedString = format!("activity-{id:?}").into();
        div()
            .id(id)
            .group(group.clone())
            .relative()
            .mx(px(8.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(selected, |d| d.bg(self.selection))
            .when(!selected, |d| d.hover(|s| s.bg(rgba(pal().hover))))
            .when_some(rail.filter(|_| !selected), |d, color| {
                d.child(
                    div()
                        .absolute()
                        .left(px(2.))
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(rgb(color)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(lead)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .relative()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.5 * z))
                            .line_height(px(20. * z))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.fg)
                            .child(title)
                            // A long title fades out into the row rather
                            // than ending in "…".
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w(px(28. * z))
                                    .bg(fade(self.row_bg(selected, false)))
                                    .group_hover(group.clone(), |s| {
                                        s.bg(fade(self.row_bg(selected, true)))
                                    }),
                            ),
                    )
                    .when(unread, |d| {
                        d.child(
                            div()
                                .size(px(6. * z))
                                .flex_none()
                                .rounded_full()
                                .bg(if selected {
                                    rgb(0xffffff)
                                } else {
                                    rgb(pal().accent_bright)
                                }),
                        )
                    })
                    .when(busy, |d| d.child(working_dots(z, c.sub))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(11. * z))
                    .text_color(c.sub)
                    .child(div().flex_1().min_w_0().truncate().child(place))
                    .children(flag)
                    .child(match digit {
                        Some(d) => {
                            crate::hint_pill(crate::keymap::default_label(&format!("workspace{d}")))
                        }
                        None => div().flex_none().child(age),
                    }),
            )
            .children(detail)
    }
}

/// From clear to `bg`, left to right.
fn fade(bg: Rgba) -> Background {
    linear_gradient(
        90.,
        linear_color_stop(Rgba { a: 0., ..bg }, 0.),
        linear_color_stop(bg, 1.),
    )
}

/// An agent's mark, white on its colour, as Rex shows it.
fn badge(name: &str, bg: u32, z: f32) -> Div {
    div()
        .size(px(16. * z))
        .flex_none()
        .rounded(px(4. * z))
        .bg(rgb(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(icon(name).size(px(11. * z)).text_color(rgb(0xffffff)))
}

/// Three dots, a brighter one stepping across them, while it works.
/// Redrawn with Claude's spinner (`AbroMux::tick_spinner`).
pub(crate) fn working_dots(z: f32, color: Rgba) -> Div {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let step = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
        / 300;
    let lit = (step % 3) as usize;
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.5 * z))
        .children((0..3).map(|i| {
            div().size(px(4. * z)).rounded_full().bg(Rgba {
                a: color.a * if i == lit { 1. } else { 0.4 },
                ..color
            })
        }))
}

/// "now", "5m", … since `at`.
fn ago(now: SystemTime, at: SystemTime) -> String {
    abromux_core::text::ago_short(now.duration_since(at).unwrap_or_default().as_secs() as i64)
}

/// A heading like a sidebar group's and its rows; nothing when there are
/// none. `dot` marks it as waiting on you; `action` goes on its right.
fn section(
    heading: &'static str,
    dot: bool,
    action: Option<AnyElement>,
    rows: Vec<AnyElement>,
    z: f32,
) -> Option<AnyElement> {
    if rows.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .mx(px(8.))
                    .mt(px(6.))
                    .px(px(6.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11. * z))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(pal().muted))
                    .child(heading.to_uppercase())
                    .when(dot, |d| {
                        d.child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(crate::status::WARNING)),
                        )
                    })
                    .child(div().flex_1())
                    .children(action),
            )
            .children(rows)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Entry, State, update_entry};
    use std::collections::HashMap;

    #[test]
    fn pill_colors_map_to_states() {
        use crate::status::*;
        assert_eq!(State::of_color(WARNING), State::Blocked);
        assert_eq!(State::of_color(RUNNING), State::Working);
        assert_eq!(State::of_color(SUCCESS), State::Done);
        assert_eq!(State::of_color(ERROR), State::Done);
    }

    #[test]
    fn failed_resets_when_error_becomes_done() {
        let mut map: HashMap<u64, Entry> = HashMap::new();
        update_entry(&mut map, 1, "cargo", Some(State::Done), true, true);
        assert!(map[&1].failed);
        update_entry(&mut map, 1, "cargo", Some(State::Done), false, true);
        assert!(!map[&1].failed);
        assert_eq!(map[&1].state, State::Done);
    }

    #[test]
    fn state_transitions_clear_doing_and_asked() {
        let mut map: HashMap<u64, Entry> = HashMap::new();
        update_entry(&mut map, 1, "Claude", Some(State::Working), false, false);
        map.get_mut(&1).unwrap().doing = Some("Read main.rs".into());
        update_entry(&mut map, 1, "Claude", Some(State::Blocked), false, false);
        assert_eq!(map[&1].doing, None);
        map.get_mut(&1).unwrap().asked = Some("Allow Bash?".into());
        update_entry(&mut map, 1, "Claude", Some(State::Working), false, false);
        assert_eq!(map[&1].asked, None);
    }

    #[test]
    fn none_only_clears_matching_source() {
        let mut map: HashMap<u64, Entry> = HashMap::new();
        update_entry(&mut map, 1, "Claude", Some(State::Done), false, true);
        update_entry(&mut map, 1, "", None, false, false);
        assert!(map.contains_key(&1));
        update_entry(&mut map, 1, "", None, false, true);
        assert!(!map.contains_key(&1));
    }
}
