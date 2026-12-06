//! What scripts and agents report about a workspace, shown under it in the
//! sidebar like cmux: status pills (`set-status`), a progress bar
//! (`set-progress`) and the newest `log` entry. Agent hooks set a pill for
//! the agent in each terminal ("Running", "Needs input").

use crate::notification::Kind as NoteKind;
use crate::workspace::Surface;
use crate::{
    AbroMux,
    settings::SidebarSettings,
    theme::*,
    workspace::{LogEntry, LogLevel, Progress, Status, Workspace},
};
use abromux_core::program_status::{self, Kind, Shown, State};
use abromux_core::status::KEEP_LOG;
pub use abromux_core::status::{ERROR, ICONS, RUNNING, SUCCESS, WARNING};
use gpui::{prelude::*, *};
use std::time::{Instant, SystemTime};

pub fn level_color(level: LogLevel) -> u32 {
    match level {
        LogLevel::Info => pal().muted,
        LogLevel::Progress => RUNNING,
        LogLevel::Success => SUCCESS,
        LogLevel::Warning => WARNING,
        LogLevel::Error => ERROR,
    }
}

impl AbroMux {
    /// Set (or replace) pill `key` on workspace `wi`.
    pub(crate) fn set_status(&mut self, wi: usize, status: Status, cx: &mut Context<Self>) {
        let ws_id = self.workspaces[wi].id;
        let list = &mut self.workspaces[wi].status;
        match list.iter_mut().find(|s| s.key == status.key) {
            Some(s) => {
                if s.value != status.value || s.color != status.color {
                    self.status_since
                        .insert((ws_id, status.key.clone()), Instant::now());
                }
                *s = status;
            }
            None => {
                self.status_since
                    .insert((ws_id, status.key.clone()), Instant::now());
                list.push(status);
            }
        }
        cx.notify();
    }

    /// Remove pill `key` from workspace `wi`; false if it wasn't there.
    pub(crate) fn clear_status(&mut self, wi: usize, key: &str, cx: &mut Context<Self>) -> bool {
        let ws_id = self.workspaces[wi].id;
        let list = &mut self.workspaces[wi].status;
        let before = list.len();
        list.retain(|s| s.key != key);
        self.status_since.remove(&(ws_id, key.to_string()));
        cx.notify();
        list.len() != before
    }

    /// A closed terminal takes its agent's pill with it.
    pub(crate) fn forget_status(&mut self, surface: EntityId) {
        self.activity.remove(&surface);
        for ws in &mut self.workspaces {
            ws.status.retain(|s| s.owner != Some(surface));
        }
    }

    pub(crate) fn set_progress(
        &mut self,
        wi: usize,
        progress: Option<Progress>,
        cx: &mut Context<Self>,
    ) {
        self.workspaces[wi].progress = progress;
        cx.notify();
    }

    pub(crate) fn add_log(
        &mut self,
        wi: usize,
        level: LogLevel,
        source: Option<String>,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let log = &mut self.workspaces[wi].log;
        log.push(LogEntry {
            level,
            source,
            message,
            at: SystemTime::now(),
        });
        let excess = log.len().saturating_sub(KEEP_LOG);
        log.drain(..excess);
        cx.notify();
    }

    /// The agent in terminal `surface`: `state` is its pill text, or None
    /// to remove it.
    pub(crate) fn set_agent_status(
        &mut self,
        surface: EntityId,
        label: &str,
        state: Option<(&str, u32)>,
        cx: &mut Context<Self>,
    ) {
        let Some(wi) = self.workspaces.iter().position(|w| w.owns(surface)) else {
            self.activity.remove(&surface);
            return;
        };
        let speaks = self.speaks_program_status(surface, cx);
        // Its own OSC 7501 report wins here too (`program_status_changed`).
        if !speaks {
            self.set_activity(
                surface,
                label,
                state.map(|(_, c)| crate::activity::State::of_color(c)),
                false,
                false,
            );
        }
        // The agent reports itself with OSC 7501: that pill is the one shown.
        if speaks {
            self.workspaces[wi]
                .status
                .retain(|s| s.owner != Some(surface) || s.program);
            cx.notify();
            return;
        }
        // "Claude 3": the surface number keeps two agents in one workspace apart.
        let key = format!(
            "{label} {}",
            self.surface_refs.get(&surface).copied().unwrap_or(0)
        );
        // One pill per terminal: the hooks' replaces what the agent also
        // reports as a program (Claude Code's OSC 9;4 progress). Keep the
        // pill where it is when only its state changes.
        self.workspaces[wi]
            .status
            .retain(|s| s.owner != Some(surface) || state.is_some() && !s.program && s.key == key);
        match state {
            Some((value, color)) => self.set_status(
                wi,
                Status {
                    key,
                    value: value.into(),
                    icon: None,
                    color: Some(color),
                    owner: Some(surface),
                    program: false,
                },
                cx,
            ),
            None => cx.notify(),
        }
    }

    /// A program in terminal `surface` changed what it reports about itself
    /// (OSC 7501, OSC 9;4): its pill follows what it shows now, and becoming
    /// blocked, done or failed notifies, as an agent's hooks do. A program
    /// that speaks OSC 7501 wins over an agent's hooks there: its pill
    /// replaces theirs. Only OSC 9;4 (no OSC 7501) from an agent with hooks
    /// is left out, as a second pill for what its hooks report.
    pub(crate) fn program_status_changed(
        &mut self,
        surface: EntityId,
        was: Option<Shown>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Surface::Terminal(term)) = self.find_tab(surface) else {
            return;
        };
        let (now, title, hooked, speaks) = {
            let t = term.read(cx);
            (
                t.program.shown(),
                t.shown_title().to_string(),
                t.agent.is_some() && !t.program.speaks(),
                t.program.speaks(),
            )
        };
        if now != was {
            self.emit_for(
                "program.status",
                surface,
                serde_json::json!({ "status": crate::program_status::to_json(now.as_ref()) }),
            );
        }
        let Some(wi) = self.workspaces.iter().position(|w| w.owns(surface)) else {
            return;
        };
        let n = self.surface_refs.get(&surface).copied().unwrap_or(0);
        // Speaking OSC 7501, it replaces the agent's hook pill too.
        self.workspaces[wi]
            .status
            .retain(|s| !(s.owner == Some(surface) && (s.program || speaks)));
        let Some(now) = now.filter(|_| !hooked) else {
            if !hooked {
                self.set_activity(surface, "", None, false, true);
            }
            cx.notify();
            return;
        };
        let r = &now.record;
        // A known agent goes by its name ("Claude", "Claude Code"), as
        // its hooks' pill and notifications do; others by their `app`.
        let agent = r
            .app
            .as_deref()
            .and_then(abromux_core::agent::Kind::from_app);
        let app = r.app.as_deref().map(program_status::display);
        // In the Activity view too, a known agent by its name ("Claude"),
        // for its badge; others by their `app`.
        let who = agent
            .map(|k| k.label().to_string())
            .or_else(|| app.clone())
            .unwrap_or_else(|| "Program".into());
        self.set_activity(
            surface,
            &who,
            Some(crate::activity::State::of_program(r.state)),
            r.state == State::Error,
            true,
        );
        let detail = r.msg.as_deref().map(program_status::display);
        let detail = match (r.title.as_deref().map(program_status::display), detail) {
            (Some(t), Some(m)) => Some(format!("{t}: {m}")),
            (t, m) => m.or(t),
        };
        match r.state {
            State::Working => self.set_activity_doing(surface, detail),
            State::Blocked => {
                let asked = detail.or_else(|| r.kind.map(|k| blocked_text(Some(k)).into()));
                self.set_activity_asked(surface, asked);
            }
            _ => {}
        }
        let (value, color) = pill_text(&now);
        let label = agent.map(|k| k.label().to_string()).or_else(|| app.clone());
        let app = agent.map(|k| k.title().to_string()).or(app);
        self.set_status(
            wi,
            Status {
                key: format!("{} {n}", label.as_deref().unwrap_or("Program")),
                value,
                icon: None,
                color: Some(color),
                owner: Some(surface),
                program: true,
            },
            cx,
        );
        let changed = was
            .as_ref()
            .is_none_or(|w| w.id != now.id || w.record.state != r.state);
        if changed && matches!(r.state, State::Blocked | State::Done | State::Error) {
            let who = app.unwrap_or(title);
            let what = r.title.as_deref().map(program_status::display);
            let body = r
                .msg
                .as_deref()
                .map(program_status::display)
                .unwrap_or_else(|| match r.state {
                    State::Blocked => blocked_text(r.kind).into(),
                    State::Error => "Failed".into(),
                    _ => "Finished".into(),
                });
            let body = match what {
                Some(w) => format!("{w}: {body}"),
                None => body,
            };
            let kind = match r.state {
                State::Blocked => NoteKind::NeedsInput,
                State::Error => NoteKind::Error,
                _ => NoteKind::Done,
            };
            self.add_notification(surface, who, body, kind, window, cx);
        }
    }

    /// Terminal `surface` runs a program that reports itself with OSC 7501,
    /// so its pill and notifications come from that, not an agent's hooks.
    pub(crate) fn speaks_program_status(&self, surface: EntityId, cx: &App) -> bool {
        matches!(self.find_tab(surface), Some(Surface::Terminal(t)) if t.read(cx).program.speaks())
    }

    /// Pills, progress and the newest log line for the sidebar row.
    pub(crate) fn render_ws_status(
        &self,
        ws: &Workspace,
        active: bool,
        sb: &SidebarSettings,
        cx: &App,
    ) -> Option<AnyElement> {
        let z = sb.font_size / 12.5;
        // An agent working or done shows as the row's dots or nothing (the
        // Activity view lists it): only one waiting on you or failed gets a pill.
        let status: Vec<&Status> = ws
            .status
            .iter()
            .filter(|_| sb.show_custom_metadata)
            .filter(|s| show_pill(s))
            .collect();
        let progress = ws.progress.as_ref().filter(|_| sb.show_progress);
        let log = ws.log.last().filter(|_| sb.show_log);
        if status.is_empty() && progress.is_none() && log.is_none() {
            return None;
        }
        let sub = if active {
            rgba(0xffffffc0)
        } else {
            rgb(pal().muted)
        };
        let fg = if active {
            rgb(0xffffff)
        } else {
            rgb(pal().text)
        };
        let agents = status.iter().filter(|s| s.owner.is_some()).count();
        let pills = status.iter().map(|s| {
            // An agent's key carries its surface number to keep it apart from
            // others; show it only when there's more than one.
            let key = match s.owner {
                Some(_) if agents == 1 => s.key.split(' ').next().unwrap_or_default().to_string(),
                _ => s.key.clone(),
            };
            // An agent's unread notification rides on its pill, one line,
            // instead of a separate bell line under the workspace. When a
            // Claude tab is actively working with no unread notification, show
            // its live tool activity instead so you can tell what it's doing.
            let detail = s
                .owner
                .filter(|_| sb.show_notification_message)
                .and_then(|o| {
                    self.notifications
                        .iter()
                        .rev()
                        .find(|n| !n.read && n.surface == o)
                        .map(|n| n.body.clone())
                })
                .or_else(|| {
                    let owner = s.owner?;
                    ws.all_surfaces()
                        .find(|sf| sf.entity_id() == owner)
                        .and_then(|sf| match sf {
                            Surface::Browser(b) => {
                                b.read(cx).chat.as_ref().and_then(|c| c.activity.clone())
                            }
                            _ => None,
                        })
                });
            let state = s.color.map_or(sub, rgb);
            // `set_agent_status`'s "Needs input".
            let needs = s.owner.is_some() && s.color == Some(WARNING);
            let running = s.owner.is_some() && s.color == Some(RUNNING);
            let elapsed = if needs || running {
                self.status_since
                    .get(&(ws.id, s.key.clone()))
                    .map(|t| t.elapsed().as_secs())
                    .filter(|&secs| secs >= 60)
                    .map(|secs| abromux_gitlab::time::ago_short(secs as i64))
            } else {
                None
            };
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .map(|d| {
                    if detail.is_some() {
                        d.w_full().min_w_0()
                    } else {
                        d.flex_none()
                    }
                })
                .bg(match (needs, active) {
                    (true, false) => rgba(WARNING << 8 | 0x22),
                    (_, true) => rgba(0x0000002e),
                    _ => tint(0x0d),
                })
                .text_size(px(10.5 * z))
                .map(|d| match s.icon.as_deref().filter(|i| ICONS.contains(i)) {
                    Some(i) => d.child(
                        icon(i)
                            .size(px(10. * z))
                            .text_color(s.color.map_or(sub, rgb)),
                    ),
                    None => d.child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(s.color.map_or(sub, rgb)),
                    ),
                })
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(sub)
                        .child(key),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(150.))
                        .truncate()
                        .text_color(if (detail.is_some() || needs) && !active {
                            state
                        } else {
                            fg
                        })
                        .child(s.value.clone()),
                )
                .children(elapsed.map(|age| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(sub)
                        .child(age)
                }))
                .children(detail.map(|t| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(if needs && !active { fg } else { sub })
                        .child(format!(
                            "· {}",
                            t.split_whitespace().collect::<Vec<_>>().join(" ")
                        ))
                }))
        });
        let progress = progress.map(|p| {
            let pct = (p.value.clamp(0., 1.) * 100.).round();
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(6.))
                        .text_size(px(10.5 * z))
                        .text_color(sub)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(p.label.clone().unwrap_or_default()),
                        )
                        .child(div().flex_none().child(format!("{pct}%"))),
                )
                .child(
                    div()
                        .h(px(3.))
                        .w_full()
                        .rounded_full()
                        .bg(if active { rgba(0x00000040) } else { tint(0x1a) })
                        .child(
                            div()
                                .h_full()
                                .w(relative(p.value.clamp(0., 1.)))
                                .rounded_full()
                                .bg(if active { rgb(0xffffff) } else { rgb(RUNNING) }),
                        ),
                )
        });
        let log = log.map(|l| {
            let color = if active {
                sub
            } else {
                rgb(level_color(l.level))
            };
            let text = match &l.source {
                Some(s) => format!("[{s}] {}", l.message),
                None => l.message.clone(),
            };
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(10.5 * z))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(color))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(if l.level == LogLevel::Info {
                            sub
                        } else {
                            color
                        })
                        .child(text),
                )
        });
        Some(
            div()
                .mt(px(4.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .when(!status.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(3.))
                            .children(pills),
                    )
                })
                .children(progress)
                .children(log)
                .into_any_element(),
        )
    }
}

pub use abromux_core::status::{log_json, status_json};

/// Whether status pill `s` is shown under its workspace row: working and
/// done agents show as dots or nothing (the Activity view lists them),
/// while blocked/failed agents and script pills stay.
pub(crate) fn show_pill(s: &Status) -> bool {
    !(s.owner.is_some() && matches!(s.color, Some(SUCCESS | RUNNING)))
}

fn blocked_text(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Permission) => "Needs approval",
        Some(Kind::Question) => "Needs an answer",
        Some(Kind::Auth) => "Needs a sign-in",
        None => "Needs input",
    }
}

/// The pill for a program's status: "Working 40%", "Needs approval",
/// "Done", "Failed", after the record's title when it has one.
fn pill_text(shown: &Shown) -> (String, u32) {
    let r = &shown.record;
    let (text, color) = match r.state {
        State::Working => (
            match r.progress {
                Some(p) => format!("Working {p}%"),
                None => "Working".into(),
            },
            RUNNING,
        ),
        State::Blocked => (blocked_text(r.kind).into(), WARNING),
        State::Done => ("Done".into(), SUCCESS),
        State::Error => ("Failed".into(), ERROR),
        State::Idle => ("Idle".into(), pal().muted),
    };
    let text = match r.title.as_deref() {
        Some(t) if !shown.id.is_empty() => format!("{}: {text}", program_status::display(t)),
        _ => text,
    };
    (text, color)
}

#[cfg(test)]
mod tests {
    use super::{ERROR, RUNNING, SUCCESS, Status, WARNING, show_pill};
    use gpui::EntityId;

    fn status(owner: Option<EntityId>, color: Option<u32>) -> Status {
        Status {
            key: "Claude 1".into(),
            value: String::new(),
            icon: None,
            color,
            owner,
            program: false,
        }
    }

    #[test]
    fn show_pill_hides_only_owned_working_and_done() {
        let owned = Some(EntityId::from(1u64));
        assert!(!show_pill(&status(owned, Some(RUNNING))));
        assert!(!show_pill(&status(owned, Some(SUCCESS))));
        assert!(show_pill(&status(owned, Some(WARNING))));
        assert!(show_pill(&status(owned, Some(ERROR))));
        // Script pills (owner: None) always show regardless of color.
        assert!(show_pill(&status(None, Some(RUNNING))));
        assert!(show_pill(&status(None, Some(SUCCESS))));
    }
}
